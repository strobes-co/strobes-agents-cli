//! An Android phone inside the app, for testing mobile apps: rooted, and with
//! the Strobes Bridge in it, through which agents use it.
//!
//! The phone and the machine it runs in (QEMU) come from the releases of
//! strobes-android-sandbox, one pinned version, checked before use. QEMU is
//! spoken to over its own input and output, so nothing else on this computer
//! can control it; ADB is open on this computer only, for one key.

use crate::adb::{self, Device, Key};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use strobes_core::api::ApiClient;
use strobes_core::config;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Notify};

type Res<T> = Result<T, String>;

const VERSION: &str = "v1.0.0";
/// Of the release's manifest.json, which has those of everything else.
const MANIFEST: &str = "39444859d72f21929df9b1868746149720bf139e2d539275389934474329c7a8";
const FROM: &str = "https://github.com/strobes-co/strobes-android-sandbox/releases/download";

const WIDTH: u32 = 720;
const HEIGHT: u32 = 1280;
/// The phone writes to its disks as it is used, beyond what is downloaded.
const ROOM: u64 = 4 << 30;
const READY_IN: Duration = Duration::from_secs(300);

pub const ARCH: &str = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" };

fn engine_name() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => return None,
    })
}

// ---- What the page sees ----

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum State {
    /// This computer can't run it, or not yet.
    Unsupported { why: String, help: String },
    Missing { size: u64 },
    Getting { done: u64, total: u64 },
    Off,
    Starting { seconds: u64, is_first: bool },
    On { port: u16, agents: Agents },
}

/// Whether agents can use it, which needs it paired with the organization.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Agents {
    Connecting,
    Ready { device_id: String },
    Failed { why: String },
}

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    #[serde(flatten)]
    pub state: State,
    /// Why the last try ended, until the next.
    pub error: String,
}

struct Machine {
    qmp: Qmp,
    child: Child,
    device: Device,
    is_ready: bool,
    agents: Agents,
    screen: Arc<tokio::sync::Mutex<Screen>>,
}

#[derive(Default)]
struct Phone {
    machine: Option<Machine>,
    getting: Option<(u64, u64)>,
    /// Since when, and whether it is this phone's first time.
    starting: Option<(Instant, bool)>,
    error: String,
}

fn phone() -> MutexGuard<'static, Phone> {
    static PHONE: OnceLock<Mutex<Phone>> = OnceLock::new();
    PHONE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Only one of getting, starting and stopping at a time.
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CANCEL: AtomicBool = AtomicBool::new(false);

fn home() -> PathBuf {
    config::config_dir().join("android")
}

fn release() -> PathBuf {
    home().join(VERSION)
}

/// What changes as the phone is used. Resetting it is deleting this.
fn own() -> PathBuf {
    home().join("phone")
}

fn is_here() -> bool {
    release().join("complete").exists()
}

pub fn status() -> Status {
    let p = phone();
    let state = if let Some((since, is_first)) = p.starting {
        State::Starting { seconds: since.elapsed().as_secs(), is_first }
    } else if let Some(m) = &p.machine {
        State::On { port: m.device.port, agents: m.agents.clone() }
    } else if let Some((done, total)) = p.getting {
        State::Getting { done, total }
    } else if let Err((why, help)) = can_run() {
        State::Unsupported { why, help }
    } else if is_here() {
        State::Off
    } else {
        State::Missing { size: if ARCH == "aarch64" { 1_191_000_000 } else { 1_296_000_000 } }
    };
    Status { state, error: p.error.clone() }
}

// ---- Can it run here? ----

fn can_run() -> Result<(), (String, String)> {
    let no = |why: &str, help: &str| Err((why.to_string(), help.to_string()));
    if engine_name().is_none() {
        return no("Android can't run on this kind of computer yet.", "It needs a Mac, or Windows or Linux on an Intel or AMD processor.");
    }
    #[cfg(target_os = "macos")]
    {
        static HAS: OnceLock<bool> = OnceLock::new();
        let has = *HAS.get_or_init(|| {
            let said = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "kern.hv_support"]).output();
            said.is_ok_and(|o| o.stdout.starts_with(b"1"))
        });
        if !has {
            return no("This Mac can't run virtual machines.", "Inside another virtual machine, Android can't start.");
        }
    }
    #[cfg(target_os = "linux")]
    if let Err(e) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm") {
        return match e.kind() {
            std::io::ErrorKind::PermissionDenied => no(
                "Your user isn't allowed to run virtual machines.",
                "Run “sudo usermod -aG kvm $USER” in a terminal, then log out and in again.",
            ),
            _ => no("Virtualization is off on this computer.", "Turn on Intel VT-x or AMD-V in its BIOS settings, then start Strobes again."),
        };
    }
    #[cfg(windows)]
    {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        if !system.join("System32\\WinHvPlatform.dll").exists() {
            return no(WINDOWS_OFF, WINDOWS_HELP);
        }
    }
    Ok(())
}

#[cfg(windows)]
const WINDOWS_OFF: &str = "Windows Hypervisor Platform is off.";
#[cfg(windows)]
const WINDOWS_HELP: &str = "Search for “Turn Windows features on or off” in Start, tick Windows Hypervisor Platform, and restart the computer.";

// ---- Getting it ----

#[derive(Deserialize, Clone)]
struct Part {
    file: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Image {
    system: Part,
    files: Part,
    efi_vars: Part,
}

#[derive(Deserialize)]
struct Manifest {
    engines: HashMap<String, Part>,
    images: HashMap<String, Image>,
}

/// Where releases come from. Another place only for tests, which has its own checksum.
fn source() -> (String, String) {
    match std::env::var("STROBES_ANDROID_FROM").ok().and_then(|v| v.split_once('#').map(|(a, b)| (a.to_string(), b.to_string()))) {
        Some(other) => other,
        None => (format!("{FROM}/{VERSION}"), MANIFEST.to_string()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn web(e: reqwest::Error) -> String {
    match e.is_connect() || e.is_timeout() {
        true => "The download couldn't be reached. Check the connection and try again.".into(),
        false => format!("The download stopped: {}", e.without_url()),
    }
}

/// Downloads into `to`, going on where an earlier try stopped.
async fn fetch(client: &reqwest::Client, url: &str, part: &Part, to: &Path, on: impl Fn(u64)) -> Res<()> {
    let text = |e: std::io::Error| format!("It couldn't be saved: {e}");
    let mut file = tokio::fs::OpenOptions::new().read(true).append(true).create(true).open(to).await.map_err(text)?;
    let mut sum = Sha256::new();
    let mut have = file.metadata().await.map_err(text)?.len();
    if have > part.size {
        file.set_len(0).await.map_err(text)?;
        have = 0;
    }
    file.seek(std::io::SeekFrom::Start(0)).await.map_err(text)?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut left = have;
    while left > 0 {
        let n = file.read(&mut buffer).await.map_err(text)?;
        if n == 0 {
            break;
        }
        sum.update(&buffer[..n]);
        left = left.saturating_sub(n as u64);
    }
    on(have);
    if have < part.size {
        let mut ask = client.get(url);
        if have > 0 {
            ask = ask.header("Range", format!("bytes={have}-"));
        }
        let mut answer = ask.send().await.and_then(|r| r.error_for_status()).map_err(web)?;
        if have > 0 && answer.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            file.set_len(0).await.map_err(text)?;
            sum = Sha256::new();
            have = 0;
        }
        while let Some(bytes) = answer.chunk().await.map_err(web)? {
            if CANCEL.load(Ordering::Relaxed) {
                return Err(String::new());
            }
            file.write_all(&bytes).await.map_err(text)?;
            sum.update(&bytes);
            have += bytes.len() as u64;
            on(have);
        }
        file.flush().await.map_err(text)?;
    }
    if hex(&sum.finalize()) != part.sha256 {
        drop(file);
        let _ = tokio::fs::remove_file(to).await;
        return Err("What was downloaded isn't what it should be. Try again.".into());
    }
    Ok(())
}

pub async fn get() -> Res<()> {
    let _busy = BUSY.try_lock().map_err(|_| "Android is busy.".to_string())?;
    can_run().map_err(|(why, help)| format!("{why} {help}"))?;
    if is_here() {
        return Ok(());
    }
    CANCEL.store(false, Ordering::Relaxed);
    {
        let mut p = phone();
        p.error.clear();
        p.getting = Some((0, 0));
    }
    let done = get_all().await;
    let mut p = phone();
    p.getting = None;
    if let Err(e) = &done {
        p.error = e.clone();
    }
    done
}

async fn get_all() -> Res<()> {
    let (from, checksum) = source();
    let client = reqwest::Client::builder()
        .user_agent(concat!("strobes/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(web)?;
    let manifest = client.get(format!("{from}/manifest.json")).send().await.and_then(|r| r.error_for_status()).map_err(web)?.bytes().await.map_err(web)?;
    if hex(&Sha256::digest(&manifest)) != checksum {
        return Err("What was downloaded isn't what it should be. Try again.".into());
    }
    let manifest: Manifest = serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    let engine = engine_name().and_then(|n| manifest.engines.get(n)).ok_or("There is no Android for this computer yet.")?;
    let image = manifest.images.get(ARCH).ok_or("There is no Android for this computer yet.")?;
    let to = release();
    std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;

    let parts = [(engine, "engine.tar.gz"), (&image.efi_vars, "efi-vars.qcow2"), (&image.files, "files.img"), (&image.system, "system.qcow2")];
    let total: u64 = parts.iter().map(|(p, _)| p.size).sum();
    let here: u64 = parts.iter().filter_map(|(_, name)| Some(std::fs::metadata(to.join(name)).ok()?.len())).sum();
    if let Ok(free) = fs4::available_space(&to) {
        let needed = total.saturating_sub(here) + ROOM;
        if free < needed {
            return Err(format!("Android needs {} GB of free space, and there are {} GB.", needed.div_ceil(1 << 30), free >> 30));
        }
    }
    let mut before = 0;
    for (part, name) in parts {
        let on = |have: u64| phone().getting = Some((before + have, total));
        fetch(&client, &format!("{from}/{}", part.file), part, &to.join(name), on).await?;
        before += part.size;
    }
    let (packed, engine) = (to.join("engine.tar.gz"), to.join("engine"));
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let _ = std::fs::remove_dir_all(&engine);
        std::fs::create_dir_all(&engine)?;
        tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&packed)?)).unpack(&engine)?;
        std::fs::remove_file(packed)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("It couldn't be unpacked: {e}"))?;
    std::fs::write(to.join("complete"), VERSION).map_err(|e| e.to_string())?;
    // Older versions: a phone made from one doesn't go on with another.
    for entry in std::fs::read_dir(home()).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('v') && name != VERSION {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

// ---- Talking to QEMU ----

#[derive(Clone)]
struct Qmp {
    input: Arc<tokio::sync::Mutex<ChildStdin>>,
    waiting: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    next: Arc<AtomicU64>,
}

impl Qmp {
    fn new(child: &mut Child) -> Option<Self> {
        let (input, output) = (child.stdin.take()?, child.stdout.take()?);
        let q = Self { input: Arc::new(tokio::sync::Mutex::new(input)), waiting: Default::default(), next: Arc::new(AtomicU64::new(1)) };
        let waiting = q.waiting.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(output).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(tx) = v["id"].as_u64().and_then(|id| waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id)) {
                    let _ = tx.send(v);
                }
            }
            // It ended: nobody waits for an answer that can't come.
            waiting.lock().unwrap_or_else(|e| e.into_inner()).clear();
        });
        Some(q)
    }

    async fn call(&self, command: &str, arguments: Value) -> Res<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let line = format!("{}\n", json!({"execute": command, "arguments": arguments, "id": id}));
        self.input.lock().await.write_all(line.as_bytes()).await.map_err(|_| "Android stopped.".to_string())?;
        let answer = tokio::time::timeout(Duration::from_secs(10), rx).await.map_err(|_| "Android didn't answer.".to_string())?;
        let answer = answer.map_err(|_| "Android stopped.".to_string())?;
        match answer["error"]["desc"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(answer["return"].clone()),
        }
    }
}

// ---- Starting and stopping ----

fn free_port() -> Res<u16> {
    // The same one each time where possible, for people's own tools.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 5585)).or_else(|_| std::net::TcpListener::bind(("127.0.0.1", 0)));
    listener.and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())
}

fn program(name: &str) -> PathBuf {
    release().join("engine").join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn quiet(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Paths in QEMU's options, where a comma would end them.
fn path(p: &Path) -> String {
    p.display().to_string().replace(',', ",,")
}

async fn make_disks(own: &Path) -> Res<()> {
    std::fs::create_dir_all(own).map_err(|e| e.to_string())?;
    let base = release().join("system.qcow2");
    let make = |args: Vec<std::ffi::OsString>| async move {
        let out = quiet(Command::new(program("qemu-img")).args(args)).output().await.map_err(|e| format!("Android's disk couldn't be made: {e}"))?;
        match out.status.success() {
            true => Ok(()),
            false => Err(format!("Android's disk couldn't be made: {}", String::from_utf8_lossy(&out.stderr).trim())),
        }
    };
    let words = |w: &[&str]| w.iter().map(|s| s.into()).collect::<Vec<std::ffi::OsString>>();
    let mut system = words(&["create", "-q", "-f", "qcow2", "-F", "qcow2", "-b"]);
    system.extend([base.into(), own.join("system.qcow2").into()]);
    make(system).await?;
    let mut data = words(&["create", "-q", "-f", "qcow2"]);
    data.extend([own.join("data.qcow2").into(), "64G".into()]);
    make(data).await?;
    std::fs::copy(release().join("efi-vars.qcow2"), own.join("efi-vars.qcow2")).map_err(|e| e.to_string())?;
    std::fs::write(own.join("version"), VERSION).map_err(|e| e.to_string())
}

fn arguments(own: &Path, port: u16) -> Vec<String> {
    let (engine, release) = (release().join("engine"), release());
    let (machine, accel) = match std::env::consts::OS {
        "macos" => ("hvf", "hvf"),
        "linux" => ("kvm", "kvm"),
        _ => ("whpx", "whpx"),
    };
    let cores = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 4));
    let mut a: Vec<String> = Vec::new();
    let mut add = |words: &[&str]| a.extend(words.iter().map(|w| w.to_string()));
    let board = match (ARCH, machine) {
        ("aarch64", _) => "virt",
        // Windows delivers interrupts itself only in this arrangement.
        (_, "whpx") => "q35,kernel-irqchip=off",
        _ => "q35",
    };
    add(&["-name", "strobes-android", "-L", &path(&engine.join("share")), "-nodefaults", "-no-user-config"]);
    add(&["-machine", board, "-accel", accel, "-cpu", if accel == "whpx" { "max" } else { "host" }]);
    add(&["-m", "3072", "-smp", &cores.to_string()]);
    add(&["-drive", &format!("if=pflash,unit=0,format=raw,readonly=on,file={}", path(&engine.join("share").join(format!("edk2-{ARCH}-code.fd"))))]);
    add(&["-drive", &format!("if=pflash,unit=1,format=qcow2,file={}", path(&own.join("efi-vars.qcow2")))]);
    let disks = [
        ("system", own.join("system.qcow2"), "format=qcow2"),
        ("data", own.join("data.qcow2"), "format=qcow2,discard=unmap"),
        ("files", release.join("files.img"), "format=raw,readonly=on"),
        ("key", own.join("key.img"), "format=raw,readonly=on"),
    ];
    for (i, (id, file, how)) in disks.iter().enumerate() {
        add(&["-drive", &format!("if=none,id={id},{how},file={}", path(file))]);
        add(&["-device", &format!("virtio-blk-pci,drive={id},serial=strobes-{id},bootindex={i}")]);
    }
    add(&["-device", "virtio-net-pci,netdev=net,romfile=", "-netdev", &format!("user,id=net,hostfwd=tcp:127.0.0.1:{port}-:5555")]);
    add(&["-device", &format!("virtio-gpu-pci,xres={WIDTH},yres={HEIGHT}"), "-display", "none"]);
    add(&["-device", "virtio-multitouch-pci", "-device", "virtio-keyboard-pci", "-device", "virtio-rng-pci"]);
    add(&["-serial", "null", "-monitor", "none", "-qmp", "stdio"]);
    a
}

/// What QEMU says when it can't start, for a person.
fn why_not(said: &str) -> String {
    let low = said.to_lowercase();
    #[cfg(windows)]
    if low.contains("whpx") || low.contains("hypervisor") {
        return format!("{WINDOWS_OFF} {WINDOWS_HELP}");
    }
    if low.contains("lock") && low.contains("write") {
        return "Another Strobes is running this Android already.".into();
    }
    if low.contains("allocate memory") {
        return "There isn't enough free memory for Android. Close something and try again.".into();
    }
    match said.lines().rfind(|l| !l.trim().is_empty()) {
        Some(line) => format!("Android couldn't start: {}", line.trim()),
        None => "Android stopped by itself.".into(),
    }
}

/// Starts it and waits until it can be used. `api` is the organization whose
/// agents may use it.
pub async fn start(api: Option<Arc<ApiClient>>) -> Res<()> {
    let _busy = BUSY.lock().await;
    if phone().machine.as_ref().is_some_and(|m| m.is_ready) {
        return Ok(());
    }
    can_run().map_err(|(why, help)| format!("{why} {help}"))?;
    if !is_here() {
        return Err("Android isn't on this computer yet. Set it up first.".into());
    }
    CANCEL.store(false, Ordering::Relaxed);
    let is_first = !own().join("version").exists();
    {
        let mut p = phone();
        p.error.clear();
        p.starting = Some((Instant::now(), is_first));
    }
    let done = launch().await;
    if done.is_err() {
        end().await;
    }
    phone().starting = None;
    match done {
        Ok(()) => {
            tokio::spawn(connect_agents(api));
            Ok(())
        }
        Err(e) => {
            phone().error = e.clone();
            Err(e)
        }
    }
}

/// The one of a Strobes that crashed would keep the disks, and run on unseen.
async fn end_leftover(own: &Path) {
    let file = own.join("pid");
    let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<u32>().ok()) else { return };
    let _ = std::fs::remove_file(&file);
    let pid = pid.to_string();
    // The number may be another program's by now.
    #[cfg(windows)]
    let (look, end) = (("tasklist", vec!["/FI".into(), format!("PID eq {pid}"), "/NH".into()]), ("taskkill", vec!["/F".into(), "/PID".into(), pid]));
    #[cfg(not(windows))]
    let (look, end) = (("ps", vec!["-o".into(), "command=".into(), "-p".into(), pid.clone()]), ("kill", vec![pid]));
    let said = quiet(Command::new(look.0).args(&look.1)).output().await;
    if said.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("qemu-system-{ARCH}"))) {
        let _ = quiet(Command::new(end.0).args(&end.1)).output().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn launch() -> Res<()> {
    let own = own();
    end_leftover(&own).await;
    if std::fs::read_to_string(own.join("version")).ok().as_deref() != Some(VERSION) {
        let _ = std::fs::remove_dir_all(&own);
    }
    if !own.join("version").exists() {
        make_disks(&own).await?;
    }
    let key = {
        let file = own.join("adbkey.pem");
        tokio::task::spawn_blocking(move || Key::load(&file)).await.map_err(|e| e.to_string())??
    };
    let mut page = format!("{}\n", key.public()).into_bytes();
    page.resize(4096, 0);
    std::fs::write(own.join("key.img"), page).map_err(|e| e.to_string())?;

    let device = Device { port: free_port()?, key };
    let log = own.join("qemu.log");
    let errors = std::fs::File::create(&log).map_err(|e| e.to_string())?;
    let mut command = Command::new(program(&format!("qemu-system-{ARCH}")));
    command.args(arguments(&own, device.port)).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(errors);
    let mut child = quiet(&mut command).kill_on_drop(true).spawn().map_err(|e| format!("Android couldn't start: {e}"))?;
    if let Some(pid) = child.id() {
        let _ = std::fs::write(own.join("pid"), pid.to_string());
    }
    let qmp = Qmp::new(&mut child).ok_or("Android couldn't start.")?;
    let screen = Arc::new(tokio::sync::Mutex::new(Screen::new(&own)?));
    phone().machine = Some(Machine {
        qmp: qmp.clone(),
        child,
        device: device.clone(),
        is_ready: false,
        agents: Agents::Connecting,
        screen,
    });
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    qmp.call("qmp_capabilities", json!({})).await.map_err(|_| why_not(&said()))?;
    let mut until = Instant::now() + READY_IN;
    let mut is_mended = false;
    loop {
        if CANCEL.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        if has_ended() {
            return Err(why_not(&said()));
        }
        if Instant::now() > until {
            return Err("Android didn't finish starting. Try again, or reset it.".into());
        }
        let ask = device.shell_within("getprop strobes.ready", Duration::from_secs(3));
        if ask.await.is_ok_and(|s| s == "1") {
            let is_cut_off = !is_mended && device.shell_within(IS_CUT_OFF, Duration::from_secs(12)).await.is_ok_and(|s| s.trim() == "yes");
            if !is_cut_off {
                break;
            }
            is_mended = true;
            let _ = device.shell_within(NO_PROXY, Duration::from_secs(6)).await;
            // Gone at once, or it would still be taken for ready.
            let _ = device.shell_within("su -c 'resetprop -d strobes.ready; reboot'", Duration::from_secs(5)).await;
            until = Instant::now() + READY_IN;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    if let Some(m) = &mut phone().machine {
        m.is_ready = true;
    }
    tokio::spawn(notice_end(log));
    Ok(())
}

fn has_ended() -> bool {
    phone().machine.as_mut().is_none_or(|m| !matches!(m.child.try_wait(), Ok(None)))
}

/// It can also stop by itself, or be turned off inside Android.
async fn notice_end(log: PathBuf) {
    let port = phone().machine.as_ref().map(|m| m.device.port);
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut p = phone();
        let Some(m) = p.machine.as_mut().filter(|m| Some(m.device.port) == port) else { return };
        if let Ok(Some(code)) = m.child.try_wait() {
            p.machine = None;
            if !code.success() {
                p.error = why_not(&std::fs::read_to_string(&log).unwrap_or_default());
            }
            return;
        }
    }
}

/// The bridge's proxy ends with it. Left set, Android checks its connection through
/// a port nobody listens on at the next start, and isn't online until the one after.
/// Settings reach the disk a little later than they are set, hence the wait.
const NO_PROXY: &str = "su -c 'am force-stop co.strobes.bridge'; settings put global http_proxy :0; \
    for s in host port exclusion_list; do settings delete global global_http_proxy_$s; done >/dev/null; \
    su -c 'n=0; while grep -q global_http_proxy_host /data/system/users/0/settings_global.xml && [ $n -lt 30 ]; do sleep 0.1; n=$((n+1)); done; sync'";

/// Whether that has happened, as when the computer lost power. Without a rule for
/// everyone no app is online; the log says if a proxy was why, and not this
/// computer's own connection.
const IS_CUT_OFF: &str = "n=0; while [ $n -lt 6 ]; do ip rule | grep -q 'uidrange 0-2147483647' && exit; sleep 1; n=$((n+1)); done; \
    logcat -d | grep -q 'NetworkMonitor.*Failed to connect to /127.0.0.1' && echo yes";

/// Ends the machine, after a moment for Android to write down what it holds.
async fn end() {
    let Some(mut m) = phone().machine.take() else { return };
    if m.is_ready {
        let _ = m.device.shell_within(NO_PROXY, Duration::from_secs(6)).await;
    }
    let _ = std::fs::remove_file(own().join("pid"));
    let _ = tokio::time::timeout(Duration::from_secs(2), m.qmp.call("quit", json!({}))).await;
    if tokio::time::timeout(Duration::from_secs(3), m.child.wait()).await.is_err() {
        let _ = m.child.kill().await;
    }
}

pub async fn stop() {
    // One that is still starting gives up first.
    CANCEL.store(true, Ordering::Relaxed);
    let _busy = BUSY.lock().await;
    end().await;
}

/// Everything in it goes: apps, accounts, files. The download stays.
pub async fn reset() -> Res<()> {
    stop().await;
    let _busy = BUSY.lock().await;
    phone().error.clear();
    let (own, keep) = (own(), std::fs::read(own().join("paired.json")).ok());
    if own.exists() {
        std::fs::remove_dir_all(&own).map_err(|e| format!("It couldn't be reset: {e}"))?;
    }
    // The organization knows this device already; it only has to be paired again.
    if let Some(keep) = keep {
        std::fs::create_dir_all(&own).and_then(|_| std::fs::write(own.join("paired.json"), keep)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The download goes too.
pub async fn remove() -> Res<()> {
    reset().await?;
    std::fs::remove_dir_all(home()).map_err(|e| format!("It couldn't be removed: {e}"))
}

fn device() -> Res<Device> {
    phone().machine.as_ref().filter(|m| m.is_ready).map(|m| m.device.clone()).ok_or_else(|| "Android isn't running.".into())
}

// ---- The screen ----

/// One picture at a time, from QEMU to here without a file on the disk.
struct Screen {
    at: PathBuf,
    #[cfg(unix)]
    pipe: tokio::net::unix::pipe::Receiver,
    /// Keeps the pipe open between pictures.
    #[cfg(unix)]
    _hold: tokio::net::unix::pipe::Sender,
}

impl Screen {
    #[cfg(unix)]
    fn new(own: &Path) -> Res<Self> {
        use std::os::unix::ffi::OsStrExt;
        let at = own.join("screen");
        let _ = std::fs::remove_file(&at);
        let name = std::ffi::CString::new(at.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: a valid path that ends in a zero.
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let options = tokio::net::unix::pipe::OpenOptions::new();
        let pipe = options.open_receiver(&at).map_err(|e| e.to_string())?;
        let hold = options.open_sender(&at).map_err(|e| e.to_string())?;
        Ok(Self { at, pipe, _hold: hold })
    }

    #[cfg(not(unix))]
    fn new(own: &Path) -> Res<Self> {
        Ok(Self { at: own.join("screen") })
    }

    /// Width, height and three bytes a point.
    async fn picture(&mut self, qmp: &Qmp) -> Res<(u32, u32, Vec<u8>)> {
        let ask = qmp.call("screendump", json!({"filename": self.at.display().to_string(), "format": "ppm"}));
        #[cfg(unix)]
        {
            let (asked, read) = tokio::join!(ask, tokio::time::timeout(Duration::from_secs(5), read_ppm(&mut self.pipe)));
            asked?;
            read.map_err(|_| "The screen didn't come.".to_string())?
        }
        #[cfg(not(unix))]
        {
            ask.await?;
            let mut file = tokio::fs::File::open(&self.at).await.map_err(|e| e.to_string())?;
            read_ppm(&mut file).await
        }
    }
}

/// "P6\nwidth height\n255\n", then the points.
async fn read_ppm(from: &mut (impl tokio::io::AsyncRead + Unpin)) -> Res<(u32, u32, Vec<u8>)> {
    let bad = |e: std::io::Error| e.to_string();
    let mut words = Vec::new();
    let mut word = String::new();
    while words.len() < 4 {
        match from.read_u8().await.map_err(bad)? {
            b if b.is_ascii_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            b => word.push(b as char),
        }
        if word.len() > 8 {
            return Err("The screen came garbled.".into());
        }
    }
    let size = |i: usize| words[i].parse::<u32>().ok().filter(|n| (1..=4096).contains(n)).ok_or("The screen came garbled.".to_string());
    let (width, height) = (size(1)?, size(2)?);
    let mut points = vec![0u8; (width * height * 3) as usize];
    from.read_exact(&mut points).await.map_err(bad)?;
    Ok((width, height, points))
}

fn jpeg(width: u32, height: u32, points: &[u8]) -> Res<String> {
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, 82);
    encoder.encode(points, width as u16, height as u16, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum View {
    /// `data` is a JPEG in base64.
    Frame { data: String, width: u32, height: u32 },
    Closed,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Input {
    /// `x` and `y` from 0 to 1.
    Touch { phase: Phase, x: f64, y: f64 },
    Key { down: bool, code: String },
    Text { text: String },
    Paste,
    Back,
    Home,
    Recents,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Down,
    Move,
    Up,
}

/// Shows the screen until `inputs` ends, and passes on what the person does.
pub async fn watch(mut inputs: mpsc::UnboundedReceiver<Input>, show: impl Fn(View) -> bool) {
    let Some((qmp, screen)) = phone().machine.as_ref().map(|m| (m.qmp.clone(), m.screen.clone())) else {
        show(View::Closed);
        return;
    };
    let touched = Arc::new(Notify::new());
    let (typing, on_touch) = (qmp.clone(), touched.clone());
    let typist = tokio::spawn(async move {
        while let Some(input) = inputs.recv().await {
            let _ = give(&typing, input).await;
            on_touch.notify_one();
        }
    });
    let (mut last, mut quiet, mut misses) = (Vec::new(), 0u32, 0);
    while !typist.is_finished() {
        let began = Instant::now();
        let got = screen.lock().await.picture(&qmp).await;
        match got {
            Ok((width, height, points)) => {
                misses = 0;
                if points == last {
                    quiet += 1;
                } else {
                    quiet = 0;
                    let made = tokio::task::spawn_blocking(move || (jpeg(width, height, &points), points)).await;
                    let Ok((Ok(data), points)) = made else { break };
                    last = points;
                    if !show(View::Frame { data, width, height }) {
                        break;
                    }
                }
            }
            Err(_) => {
                misses += 1;
                if misses > 3 || has_ended() {
                    show(View::Closed);
                    break;
                }
            }
        }
        // Nothing moves: look less often, until the person does something.
        let pause = Duration::from_millis(if quiet > 30 { 250 } else { 45 });
        tokio::select! {
            _ = tokio::time::sleep(pause.saturating_sub(began.elapsed())) => {}
            _ = touched.notified() => quiet = 0,
        }
    }
    typist.abort();
}

fn touch_events(phase: Phase, x: f64, y: f64) -> Value {
    let at = |v: f64| (v.clamp(0.0, 1.0) * 32767.0) as i64;
    // Without an id of its own, a finger is lifted.
    let id = if phase == Phase::Up { -1 } else { 0 };
    let finger = |kind: &str, axis: &str, value: i64| json!({"type": "mtt", "data": {"type": kind, "slot": 0, "tracking-id": id, "axis": axis, "value": value}});
    let press = |down: bool| json!({"type": "btn", "data": {"button": "touch", "down": down}});
    match phase {
        Phase::Down => json!([finger("begin", "x", 0), press(true), finger("data", "x", at(x)), finger("data", "y", at(y))]),
        Phase::Move => json!([finger("update", "x", 0), finger("data", "x", at(x)), finger("data", "y", at(y))]),
        Phase::Up => json!([finger("end", "x", 0), press(false)]),
    }
}

async fn give(qmp: &Qmp, input: Input) -> Res<()> {
    let events = match input {
        Input::Touch { phase, x, y } => touch_events(phase, x, y),
        Input::Key { down, code } => match qcode(&code) {
            Some(key) => json!([{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": key}}}]),
            None => return Ok(()),
        },
        Input::Text { text } => return type_text(&text).await,
        // The app asks the clipboard before it gets here.
        Input::Paste => return Ok(()),
        Input::Back => return device()?.shell("input keyevent BACK").await.map(drop),
        Input::Home => return device()?.shell("input keyevent HOME").await.map(drop),
        Input::Recents => return device()?.shell("input keyevent APP_SWITCH").await.map(drop),
    };
    qmp.call("input-send-event", json!({"events": events})).await.map(drop)
}

/// Android's own command types letters, digits and signs of the plain keyboard only.
async fn type_text(text: &str) -> Res<()> {
    let device = device()?;
    for (i, line) in text.lines().take(50).enumerate() {
        if i > 0 {
            device.shell("input keyevent ENTER").await?;
        }
        let plain: String = line.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(4000).collect();
        if !plain.is_empty() {
            // It reads %s as a space.
            device.shell(&format!("input text {}", adb::quoted(&plain.replace(' ', "%s")))).await?;
        }
    }
    Ok(())
}

/// The page's name of a key, as QEMU calls it.
fn qcode(code: &str) -> Option<String> {
    if let Some(letter) = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit")).filter(|l| l.len() == 1) {
        return Some(letter.to_lowercase());
    }
    if let Some(n) = code.strip_prefix('F').filter(|n| n.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n))) {
        return Some(format!("f{n}"));
    }
    if let Some(n) = code.strip_prefix("Numpad").filter(|n| n.len() == 1) {
        return Some(format!("kp_{n}"));
    }
    let name = match code {
        "Enter" => "ret",
        "NumpadEnter" => "kp_enter",
        "Escape" => "esc",
        "Backspace" => "backspace",
        "Tab" => "tab",
        "Space" => "spc",
        "Minus" => "minus",
        "Equal" => "equal",
        "BracketLeft" => "bracket_left",
        "BracketRight" => "bracket_right",
        "Backslash" => "backslash",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "Backquote" => "grave_accent",
        "Comma" => "comma",
        "Period" => "dot",
        "Slash" => "slash",
        "ArrowUp" => "up",
        "ArrowDown" => "down",
        "ArrowLeft" => "left",
        "ArrowRight" => "right",
        "Home" => "home",
        "End" => "end",
        "PageUp" => "pgup",
        "PageDown" => "pgdn",
        "Delete" => "delete",
        "ShiftLeft" => "shift",
        "ShiftRight" => "shift_r",
        "ControlLeft" => "ctrl",
        "ControlRight" => "ctrl_r",
        "AltLeft" => "alt",
        "AltRight" => "alt_r",
        "CapsLock" => "caps_lock",
        _ => return None,
    };
    Some(name.to_string())
}

// ---- Apps ----

/// The APKs of an app in parts, without the ones for other processors.
fn parts_of(file: &Path) -> Res<Vec<Vec<u8>>> {
    use std::io::Read;
    let bad = "This file isn't an Android app.";
    let mut zip = zip::ZipArchive::new(std::fs::File::open(file).map_err(|e| e.to_string())?).map_err(|_| bad)?;
    let others = ["armeabi", "armeabi_v7a", "x86", "mips", if ARCH == "aarch64" { "x86_64" } else { "" }];
    let names: Vec<String> = zip
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .filter(|n| n.ends_with(".apk"))
        .filter(|n| {
            let split = n.trim_end_matches(".apk").rsplit('.').next().unwrap_or("").replace('-', "_");
            !others.contains(&split.trim_start_matches("config_"))
        })
        .collect();
    let mut out = Vec::new();
    for name in names {
        let mut bytes = Vec::new();
        zip.by_name(&name).and_then(|mut f| f.read_to_end(&mut bytes).map_err(Into::into)).map_err(|_| bad)?;
        out.push(bytes);
    }
    if out.is_empty() {
        return Err(bad.into());
    }
    Ok(out)
}

fn refused(said: &str) -> String {
    let code = said.split(['[', ']', ':']).map(str::trim).find(|w| w.starts_with("INSTALL_")).unwrap_or("");
    match code {
        "INSTALL_FAILED_NO_MATCHING_ABIS" => "This app isn't made for this kind of processor.".into(),
        "INSTALL_FAILED_OLDER_SDK" => "This app needs a newer Android.".into(),
        "INSTALL_FAILED_DEPRECATED_SDK_VERSION" => "This app is made for an Android too old to install.".into(),
        "INSTALL_FAILED_UPDATE_INCOMPATIBLE" => "Another build of this app is installed. Remove that one first.".into(),
        "INSTALL_FAILED_VERSION_DOWNGRADE" => "A newer version of this app is installed. Remove that one first.".into(),
        "INSTALL_FAILED_MISSING_SPLIT" => "This is only one part of an app. Use the .apks or .xapk file with all of them.".into(),
        "INSTALL_FAILED_INSUFFICIENT_STORAGE" => "Android has no room left for it.".into(),
        "INSTALL_PARSE_FAILED_NOT_APK" => "This file isn't an Android app.".into(),
        _ => format!("Android refused it: {}", said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no reason given")),
    }
}

/// Installs an .apk, or an .apks or .xapk with an app in parts.
pub async fn install(file: &Path) -> Res<()> {
    let device = device()?;
    let kind = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if kind == "apk" {
        let open = tokio::fs::File::open(file).await.map_err(|e| e.to_string())?;
        let size = open.metadata().await.map_err(|e| e.to_string())?.len();
        let said = device.feed(&format!("cmd package install -r -S {size}"), open, |_| {}).await?;
        return if said.contains("Success") { Ok(()) } else { Err(refused(&said)) };
    }
    if !matches!(kind.as_str(), "apks" | "xapk" | "apkm") {
        return Err("Choose an .apk, .apks or .xapk file.".into());
    }
    let from = file.to_path_buf();
    let parts = tokio::task::spawn_blocking(move || parts_of(&from)).await.map_err(|e| e.to_string())??;
    let said = device.shell("cmd package install-create -r").await?;
    let session: u32 = said.split(['[', ']']).nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| refused(&said))?;
    for (i, part) in parts.iter().enumerate() {
        let said = device.feed(&format!("cmd package install-write -S {} {session} part{i} -", part.len()), &part[..], |_| {}).await?;
        if !said.contains("Success") {
            let _ = device.shell(&format!("cmd package install-abandon {session}")).await;
            return Err(refused(&said));
        }
    }
    let said = device.shell_within(&format!("cmd package install-commit {session}"), Duration::from_secs(180)).await?;
    if said.contains("Success") { Ok(()) } else { Err(refused(&said)) }
}

// ---- Agents ----

/// Which test device this phone is, for each organization it was paired with.
#[derive(Serialize, Deserialize, Default)]
struct Paired {
    devices: HashMap<String, String>,
    /// The one the bridge is set up for now.
    now: Option<String>,
}

fn paired() -> Paired {
    std::fs::read_to_string(own().join("paired.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(p: &Paired) {
    if let Ok(text) = serde_json::to_string(p) {
        let _ = strobes_core::mcp::write_private(&own().join("paired.json"), &text);
    }
}

/// Lets the agents of `api`'s organization use the phone while it is on.
pub async fn connect_agents(api: Option<Arc<ApiClient>>) {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let set = |agents: Agents| {
        if let Some(m) = &mut phone().machine {
            m.agents = agents;
        }
    };
    set(Agents::Connecting);
    let Some(api) = api else {
        return set(Agents::Failed { why: "Sign in to let agents use it.".into() });
    };
    let mut done = pair(&api).await;
    if done.is_err() && device().is_ok() {
        // Android is busy right after a start.
        tokio::time::sleep(Duration::from_secs(2)).await;
        done = pair(&api).await;
    }
    set(match done {
        Ok(device_id) => Agents::Ready { device_id },
        Err(why) => Agents::Failed { why },
    });
}

async fn devices(api: &ApiClient, method: &str, rest: &str, body: Option<Value>) -> Res<(u16, Value)> {
    let url = api.resolve_api_path(&format!("/cli/test-devices/{rest}")).map_err(|e| e.to_string())?;
    let (status, text) = api.raw(method, &url, body).await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).unwrap_or_default();
    match status {
        401 => Err("Your sign-in is no longer valid. Sign in again.".into()),
        // A page of its own, not an answer about a device.
        404 if rest.is_empty() => Err("Your Strobes server needs an update before agents can use it.".into()),
        403 => Err("Your role in the organization doesn't allow adding test devices. Ask an administrator for the Shell settings permission.".into()),
        s if s >= 500 => Err("Strobes couldn't add this phone just now. Try again in a moment.".into()),
        s => Ok((s, v)),
    }
}

/// The server without the path, as the bridge wants it, and the address its name
/// has on this computer when only this computer knows it.
async fn server_for_phone(base: &str) -> Res<(String, Option<(String, std::net::IpAddr)>)> {
    let mut url = url::Url::parse(base).map_err(|e| e.to_string())?;
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let known = tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await.ok().and_then(|mut a| a.next()).map(|a| a.ip());
    let mut pinned = None;
    if host == "localhost" || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        url.set_host(Some(THIS_COMPUTER)).map_err(|e| e.to_string())?;
    } else if let Some(ip) = known.filter(|ip| host.parse::<std::net::IpAddr>().is_err() && is_private(ip)) {
        // From a hosts file or an office's own DNS, perhaps.
        let ip = if ip.is_loopback() { THIS_COMPUTER.parse().expect("an address") } else { ip };
        pinned = Some((host, ip));
    }
    Ok((url.origin().ascii_serialization(), pinned))
}

/// What the phone calls this computer.
const THIS_COMPUTER: &str = "10.0.2.2";

fn is_private(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// Tells the phone the address of a name. Forgotten when it is turned off.
async fn pin_name(device: &Device, name: &str, ip: std::net::IpAddr) -> Res<()> {
    let hosts = "/system/etc/hosts";
    let own = "/data/adb/strobes/hosts";
    let line = format!("{ip} {name}");
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return Err("The server has an unusual name.".into());
    }
    let command = format!(
        "grep -qxF '{line}' {hosts} || {{ (cat {hosts}; echo '{line}') > {own}.new; mv {own}.new {own}; chmod 644 {own}; chcon u:object_r:system_file:s0 {own}; mount --bind {own} {hosts}; }}"
    );
    device.shell(&format!("su -c {}", adb::quoted(&command))).await.map(drop)
}

async fn pair(api: &ApiClient) -> Res<String> {
    let device = device()?;
    let profile = &api.profile;
    let base = profile.http_base().map_err(|e| e.to_string())?;
    let account = format!("{base} {}", profile.org_id);
    let (server, pinned) = server_for_phone(&base).await?;
    if let Some((name, ip)) = pinned {
        pin_name(&device, &name, ip).await?;
    }
    let mut kept = paired();

    let mut known = None;
    if let Some(id) = kept.devices.get(&account) {
        let (status, d) = devices(api, "GET", &format!("{id}/"), None).await?;
        // Someone may have removed or blocked it in the web console.
        if status == 200 && d["is_revoked"] != true {
            known = Some(id.clone());
        }
    }
    // Set up already: only started. By itself it would do that too, but late,
    // and after a failed try it waits longer and longer.
    if let Some(id) = known.as_ref().filter(|_| kept.now.as_ref() == Some(&account)) {
        let service = "am force-stop co.strobes.bridge; am start-foreground-service -n co.strobes.bridge/.BridgeForegroundService -a co.strobes.bridge.action.START";
        device.shell(&format!("su -c {}", adb::quoted(service))).await?;
        if is_connected(api, id, 25).await? {
            return Ok(id.clone());
        }
    }
    let made = match &known {
        Some(id) => devices(api, "POST", &format!("{id}/regenerate-token/"), Some(json!({}))).await?.1,
        None => {
            // Names are one of a kind in an organization.
            let name = format!("Android on a computer {}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
            let (status, d) = devices(api, "POST", "", Some(json!({"name": name, "platform": "android"}))).await?;
            if status != 201 {
                return Err(format!("Strobes couldn't add this phone ({status})."));
            }
            d
        }
    };
    let word = |k: &str| made[k].as_str().map(String::from).ok_or("Strobes answered without what the phone needs.".to_string());
    let (id, token, bridge, name) = (word("id")?, word("token")?, word("bridge_id")?, word("name")?);
    kept.devices.insert(account.clone(), id.clone());
    kept.now = None;
    save(&kept);

    let mut link = url::Url::parse("strobesbridge://pair").map_err(|e| e.to_string())?;
    link.query_pairs_mut()
        .append_pair("server", &server)
        .append_pair("org_id", &profile.org_id)
        .append_pair("api_key", &token)
        .append_pair("bridge_id", &bridge)
        .append_pair("name", &name);
    device.shell("am force-stop co.strobes.bridge").await?;
    // Quoted for Android, as + would stay a plus there.
    let link = link.as_str().replace('+', "%20");
    device.shell(&format!("am start -W -a android.intent.action.VIEW -n co.strobes.bridge/.MainActivity -d {}", adb::quoted(&link))).await?;
    press_start(&device).await?;
    if !is_connected(api, &id, 30).await? {
        return Err("The phone couldn't reach Strobes.".into());
    }
    kept.now = Some(account);
    save(&kept);
    let _ = device.shell("input keyevent HOME").await;
    Ok(id)
}

/// The bridge fills in what the link says and waits for its button. The same
/// one stops it, should it have started by itself in the meantime.
async fn press_start(device: &Device) -> Res<()> {
    for _ in 0..12 {
        let page = device.shell("uiautomator dump /data/local/tmp/page.xml >/dev/null 2>&1; cat /data/local/tmp/page.xml; rm -f /data/local/tmp/page.xml").await?;
        if let Some((x, y)) = middle_of(&page, "Start bridge") {
            device.shell(&format!("input tap {x} {y}")).await?;
            return Ok(());
        }
        if let Some((x, y)) = middle_of(&page, "Stop") {
            device.shell(&format!("input tap {x} {y}")).await?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            continue;
        }
        // Below what fits on the screen.
        device.shell("input swipe 360 900 360 300 200").await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    Err("The bridge in the phone didn't open.".into())
}

/// Where the thing with this text is, in what `uiautomator` says.
fn middle_of(page: &str, text: &str) -> Option<(i32, i32)> {
    let node = page.split("<node ").find(|n| n.to_lowercase().contains(&format!("text=\"{}\"", text.to_lowercase())))?;
    let bounds = node.split("bounds=\"").nth(1)?.split('"').next()?;
    let n: Vec<i32> = bounds.split(|c: char| !c.is_ascii_digit()).filter_map(|w| w.parse().ok()).collect();
    match n[..] {
        [left, top, right, bottom] if right > left && bottom > top => Some(((left + right) / 2, (top + bottom) / 2)),
        _ => None,
    }
}

async fn is_connected(api: &ApiClient, id: &str, seconds: u64) -> Res<bool> {
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        if devices(api, "GET", &format!("{id}/"), None).await?.1["connected"] == true {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Ok(false)
}

/// The tool agents have for it: they can't use a phone that is off.
pub fn offer_to_agents(api: impl Fn() -> Option<Arc<ApiClient>> + Send + Sync + 'static) {
    let api = Arc::new(api);
    strobes_core::own_tools::offer(
        "android_start",
        "Starts the rooted Android phone on the user's computer, which they can watch, and gives its device_id for the other android_* tools. \
         Use it when a task needs an Android device: to install and run an app, look at its screens, capture its traffic or hook it with Frida. \
         Takes about half a minute when it is off. Always pass the device_id it gives.",
        json!({"type": "object", "properties": {}}),
        move |_| {
            let api = api.clone();
            async move { start_for_agent(api()).await }
        },
    );
}

async fn start_for_agent(api: Option<Arc<ApiClient>>) -> Res<String> {
    if !is_here() {
        return Err("There is no Android on this computer yet. Ask the user to open the Android panel in Strobes and choose Set up Android.".into());
    }
    start(api).await?;
    for _ in 0..90 {
        match status().state {
            State::On { agents: Agents::Ready { device_id }, .. } => {
                let abi = if ARCH == "aarch64" { "arm64-v8a" } else { "x86_64, and arm64-v8a through a translator" };
                return Ok(json!({"device_id": device_id, "android": "17", "root": true, "screen": format!("{WIDTH}x{HEIGHT}"), "runs": abi, "google_play": false}).to_string());
            }
            State::On { agents: Agents::Failed { why }, .. } => return Err(why),
            State::On { .. } => tokio::time::sleep(Duration::from_secs(1)).await,
            _ => return Err("Android stopped.".into()),
        }
    }
    Err("The phone started but didn't connect to Strobes.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_picture_from_qemu() {
        let mut from: &[u8] = b"P6\n2 1\n255\nabcdefrest";
        assert_eq!(read_ppm(&mut from).await.unwrap(), (2, 1, b"abcdef".to_vec()));
        assert_eq!(from, b"rest");
        assert!(read_ppm(&mut &b"P6\n99999 1\n255\n"[..]).await.is_err());
        assert!(jpeg(2, 1, b"abcdef").unwrap().starts_with("/9j/"));
    }

    #[test]
    fn keys_by_their_place() {
        let of = |c| qcode(c);
        assert_eq!(of("KeyA").as_deref(), Some("a"));
        assert_eq!(of("Digit7").as_deref(), Some("7"));
        assert_eq!(of("F11").as_deref(), Some("f11"));
        assert_eq!(of("Numpad3").as_deref(), Some("kp_3"));
        assert_eq!((of("F99"), of("MetaLeft"), of("Fn")), (None, None, None));
    }

    #[test]
    fn a_button_by_its_text() {
        let page = r#"<node text="Stop" bounds="[0,0][10,10]"/><node index="1" text="START BRIDGE" bounds="[20,1000][700,1080]"/>"#;
        assert_eq!(middle_of(page, "Start bridge"), Some((360, 1040)));
        assert_eq!(middle_of(page, "Other"), None);
    }

    #[tokio::test]
    async fn the_server_as_the_phone_sees_it() {
        let of = |b: &'static str| async move { server_for_phone(b).await.unwrap() };
        assert_eq!(of("http://localhost:8001/api").await, ("http://10.0.2.2:8001".into(), None));
        assert_eq!(of("http://127.0.0.1").await, ("http://10.0.2.2".into(), None));
        assert_eq!(of("https://203.0.113.9/api").await, ("https://203.0.113.9".into(), None));
    }

    #[test]
    fn why_an_app_is_refused() {
        assert!(refused("Failure [INSTALL_FAILED_NO_MATCHING_ABIS: Failed to extract native libraries]").contains("processor"));
        assert!(refused("Failure [SOMETHING_NEW]").contains("SOMETHING_NEW"));
    }

    #[test]
    fn a_comma_in_a_path() {
        assert_eq!(path(Path::new("/a,b/c")), "/a,,b/c");
    }
}
