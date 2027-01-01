//! Just enough of ADB to run commands in our Android and install apps on it.
//!
//! Nobody has to have Google's `adb`: this speaks its protocol to the device
//! directly, one connection per command.

use base64::Engine;
use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, RsaPrivateKey};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type Res<T> = Result<T, String>;

const CNXN: u32 = u32::from_le_bytes(*b"CNXN");
const AUTH: u32 = u32::from_le_bytes(*b"AUTH");
const OPEN: u32 = u32::from_le_bytes(*b"OPEN");
const OKAY: u32 = u32::from_le_bytes(*b"OKAY");
const WRTE: u32 = u32::from_le_bytes(*b"WRTE");
const CLSE: u32 = u32::from_le_bytes(*b"CLSE");
const VERSION: u32 = 0x0100_0001;
const MOST: u32 = 256 * 1024;
const MODULUS: usize = 256;

#[derive(Clone)]
pub struct Key(RsaPrivateKey);

impl Key {
    /// The key kept at `path`, made the first time.
    pub fn load(path: &Path) -> Res<Self> {
        if let Ok(pem) = std::fs::read_to_string(path) {
            if let Ok(key) = RsaPrivateKey::from_pkcs8_pem(&pem) {
                return Ok(Self(key));
            }
        }
        let key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, MODULUS * 8).map_err(|e| e.to_string())?;
        let pem = key.to_pkcs8_pem(LineEnding::LF).map_err(|e| e.to_string())?;
        strobes_core::mcp::write_private(path, &pem).map_err(|e| e.to_string())?;
        Ok(Self(key))
    }

    /// As Android keeps it in `adb_keys`: the numbers its own code works with.
    pub fn public(&self) -> String {
        let n = self.0.n();
        let word = BigUint::from(1u64 << 32);
        // -1/n modulo 2^32, by Newton's method.
        let low = (n % &word).to_bytes_le().iter().rev().fold(0u32, |a, b| a << 8 | *b as u32);
        let inverse = (0..5).fold(low, |x, _| x.wrapping_mul(2u32.wrapping_sub(low.wrapping_mul(x))));
        let square = BigUint::from(1u8) << (MODULUS * 8 * 2);
        let fixed = |v: &BigUint| {
            let mut b = v.to_bytes_le();
            b.resize(MODULUS, 0);
            b
        };
        let mut out = Vec::new();
        out.extend((MODULUS as u32 / 4).to_le_bytes());
        out.extend(inverse.wrapping_neg().to_le_bytes());
        out.extend(fixed(n));
        out.extend(fixed(&(square % n)));
        out.extend(65537u32.to_le_bytes());
        format!("{} strobes", base64::engine::general_purpose::STANDARD.encode(out))
    }

    fn sign(&self, token: &[u8]) -> Res<Vec<u8>> {
        // The token stands in for a SHA-1 hash.
        let prefix = [0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14];
        let scheme = Pkcs1v15Sign { hash_len: Some(20), prefix: prefix.into() };
        self.0.sign(scheme, token).map_err(|e| e.to_string())
    }
}

struct Message {
    command: u32,
    arg0: u32,
    data: Vec<u8>,
}

struct Connection {
    stream: TcpStream,
    /// What the device takes in one go.
    most: usize,
}

impl Connection {
    async fn open(port: u16, key: &Key) -> Res<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let mut c = Self { stream, most: 4096 };
        c.send(CNXN, VERSION, MOST, b"host::strobes\0").await?;
        let mut has_signed = false;
        loop {
            let m = c.read().await?;
            match m.command {
                CNXN => {
                    // Its limit is in the second argument, kept by `read` as `most`.
                    return Ok(c);
                }
                AUTH if !has_signed => {
                    has_signed = true;
                    let signed = key.sign(&m.data)?;
                    c.send(AUTH, 2, 0, &signed).await?;
                }
                // It would now ask the person in Android: ours is known, or not yet.
                AUTH => return Err("Android doesn't know this computer yet.".into()),
                _ => {}
            }
        }
    }

    async fn send(&mut self, command: u32, arg0: u32, arg1: u32, data: &[u8]) -> Res<()> {
        let sum = data.iter().fold(0u32, |a, b| a.wrapping_add(*b as u32));
        let mut out = Vec::with_capacity(24 + data.len());
        for v in [command, arg0, arg1, data.len() as u32, sum, !command] {
            out.extend(v.to_le_bytes());
        }
        out.extend(data);
        self.stream.write_all(&out).await.map_err(|e| e.to_string())
    }

    async fn read(&mut self) -> Res<Message> {
        let mut head = [0u8; 24];
        self.stream.read_exact(&mut head).await.map_err(|e| e.to_string())?;
        let at = |i: usize| u32::from_le_bytes(head[i * 4..i * 4 + 4].try_into().expect("four bytes"));
        if at(5) != !at(0) || at(3) > 1024 * 1024 {
            return Err("Android sent something unexpected.".into());
        }
        if at(0) == CNXN {
            self.most = at(2).clamp(4096, MOST) as usize;
        }
        let mut data = vec![0u8; at(3) as usize];
        self.stream.read_exact(&mut data).await.map_err(|e| e.to_string())?;
        Ok(Message { command: at(0), arg0: at(1), data })
    }
}

/// A connection with `service` running, and the device's number for it. Android
/// restarts its end of ADB now and then: that is tried again, as nothing ran yet.
async fn begin(port: u16, key: &Key, service: &str) -> Res<(Connection, u32)> {
    let mut tries = 0;
    loop {
        tries += 1;
        let one = async {
            let mut c = Connection::open(port, key).await?;
            c.send(OPEN, 1, 0, format!("{service}\0").as_bytes()).await?;
            loop {
                let m = c.read().await?;
                match m.command {
                    OKAY => return Ok((c, m.arg0)),
                    CLSE => return Err("Android refused the command.".to_string()),
                    _ => {}
                }
            }
        };
        match one.await {
            Err(_) if tries < 4 => tokio::time::sleep(Duration::from_millis(400)).await,
            done => return done,
        }
    }
}

/// Runs `service` with `input`, and gives everything it says until it ends.
async fn service(port: u16, key: &Key, service: &str, mut input: impl AsyncRead + Unpin, mut on_sent: impl FnMut(u64)) -> Res<Vec<u8>> {
    let (mut c, id) = begin(port, key, service).await?;
    let (mut out, mut sent, mut is_done) = (Vec::new(), 0u64, false);
    let mut chunk = vec![0u8; c.most];
    // It is ready for the first piece already.
    let mut next = Some(Message { command: OKAY, arg0: id, data: Vec::new() });
    loop {
        let m = match next.take() {
            Some(m) => m,
            None => c.read().await?,
        };
        match m.command {
            WRTE => {
                out.extend(&m.data);
                c.send(OKAY, 1, m.arg0, &[]).await?;
            }
            // It took the last piece: here is the next.
            OKAY if !is_done => {
                let mut have = 0;
                while have < chunk.len() {
                    let n = input.read(&mut chunk[have..]).await.map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    have += n;
                }
                if have == 0 {
                    is_done = true;
                    continue;
                }
                sent += have as u64;
                c.send(WRTE, 1, m.arg0, &chunk[..have]).await?;
                on_sent(sent);
            }
            CLSE => return Ok(out),
            _ => {}
        }
    }
}

#[derive(Clone)]
pub struct Device {
    pub port: u16,
    pub key: Key,
}

impl Device {
    pub async fn shell(&self, command: &str) -> Res<String> {
        self.shell_within(command, Duration::from_secs(20)).await
    }

    pub async fn shell_within(&self, command: &str, limit: Duration) -> Res<String> {
        let what = format!("shell:{command}");
        let run = service(self.port, &self.key, &what, tokio::io::empty(), |_| {});
        let out = tokio::time::timeout(limit, run).await.map_err(|_| "Android didn't answer in time.".to_string())??;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// Runs `command` with `size` bytes of `input`, which it has to know to expect.
    pub async fn feed(&self, command: &str, input: impl AsyncRead + Unpin, on_sent: impl FnMut(u64)) -> Res<String> {
        let out = service(self.port, &self.key, &format!("exec:{command}"), input, on_sent).await?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }
}

/// `text` as one word for Android's shell.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_as_android_writes_it() {
        let path = std::env::temp_dir().join(format!("adbkey-{}", uuid::Uuid::new_v4()));
        let key = Key::load(&path).unwrap();
        assert_eq!(key.public(), Key::load(&path).unwrap().public(), "the same one the next time");
        let public = key.public();
        let raw = base64::engine::general_purpose::STANDARD.decode(public.split(' ').next().unwrap()).unwrap();
        assert_eq!(raw.len(), 4 + 4 + 256 + 256 + 4);
        assert_eq!(raw[..4], 64u32.to_le_bytes());
        // n * n0inv is -1 modulo 2^32.
        let word = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
        assert_eq!(word(8).wrapping_mul(word(4)), u32::MAX);
        assert_eq!(key.sign(&[7; 20]).unwrap().len(), 256);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn words_for_the_shell() {
        assert_eq!(quoted("it's $HOME"), r"'it'\''s $HOME'");
    }
}
