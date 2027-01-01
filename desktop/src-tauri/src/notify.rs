//! System notifications that lead somewhere: a click opens the task, and an action
//! that waits for approval can be decided from the notification itself.

use std::sync::OnceLock;

/// What a notification is about. Goes with it as its id, so that one clicked
/// after a restart still leads there.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub org_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub approval_id: Option<String>,
}

impl Place {
    fn id(&self) -> String {
        [&self.org_id, &self.workspace_id, &self.thread_id, self.approval_id.as_ref().unwrap_or(&String::new())].map(String::as_str).join("|")
    }

    fn read(id: &str) -> Option<Self> {
        let parts: Vec<&str> = id.split('|').collect();
        let [org, workspace, thread, approval, ..] = parts[..] else { return None };
        Some(Self { org_id: org.into(), workspace_id: workspace.into(), thread_id: thread.into(), approval_id: Some(approval.to_string()).filter(|a| !a.is_empty()) })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    Open,
    Approve,
    Reject,
}

impl Said {
    fn read(action: &str) -> Self {
        match action {
            "approve" => Self::Approve,
            "reject" => Self::Reject,
            _ => Self::Open,
        }
    }
}

pub struct Note {
    pub title: String,
    pub body: String,
    pub place: Option<Place>,
    /// For what waits for the person.
    pub has_sound: bool,
}

type Handler = Box<dyn Fn(Place, Said) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

fn tell(id: &str, action: &str) {
    if let (Some(place), Some(handler)) = (Place::read(id), HANDLER.get()) {
        handler(place, Said::read(action));
    }
}

/// Before the app has finished starting, or a click that started it is lost.
pub fn listen(handler: impl Fn(Place, Said) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(handler));
    #[cfg(target_os = "macos")]
    mac::listen();
}

pub fn send(note: Note) {
    #[cfg(target_os = "macos")]
    tauri::async_runtime::spawn(mac::send(note));
    // Both wait for an answer, or for the system's own service.
    #[cfg(not(target_os = "macos"))]
    std::thread::spawn(move || other::send(note));
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{tell, Note};
    use crate::setup::mac::{ask_notifications, center};
    use block2::DynBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread};
    use objc2_foundation::{NSArray, NSSet, NSString};
    use objc2_user_notifications::*;

    define_class!(
        // SAFETY: NSObject has no rules for its subclasses, and this has no fields.
        #[unsafe(super(NSObject))]
        #[name = "StrobesNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// What is sent with the window in front is about something else: shown too.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(&self, _: &UNUserNotificationCenter, _: &UNNotification, done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
                done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, _: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &DynBlock<dyn Fn()>) {
                tell(&response.notification().request().identifier().to_string(), &response.actionIdentifier().to_string());
                done.call(());
            }
        }
    );

    pub fn listen() {
        let Some(center) = center() else { return };
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center doesn't keep it.
        std::mem::forget(delegate);
        let action = |id: &str, title: &str, options| UNNotificationAction::actionWithIdentifier_title_options(&NSString::from_str(id), &NSString::from_str(title), options);
        let approve = action("approve", "Approve", UNNotificationActionOptions::AuthenticationRequired);
        let reject = action("reject", "Reject", UNNotificationActionOptions::Destructive);
        let category = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str("approval"),
            &NSArray::from_retained_slice(&[approve, reject]),
            &NSArray::new(),
            UNNotificationCategoryOptions::empty(),
        );
        center.setNotificationCategories(&NSSet::from_retained_slice(&[category]));
    }

    /// Asks first when nobody did: macOS drops what comes before that.
    pub async fn send(note: Note) {
        ask_notifications().await;
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&note.title));
        content.setBody(&NSString::from_str(&note.body));
        if note.has_sound {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        if let Some(p) = &note.place {
            content.setThreadIdentifier(&NSString::from_str(&p.thread_id));
            if p.approval_id.is_some() {
                content.setCategoryIdentifier(&NSString::from_str("approval"));
            }
        }
        // A new one each time: the same id would replace the one before without a sign.
        let id = format!("{}|{}", note.place.map(|p| p.id()).unwrap_or_default(), uuid::Uuid::new_v4());
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
        center.addNotificationRequest_withCompletionHandler(&request, None);
    }
}

#[cfg(target_os = "linux")]
mod other {
    use super::{tell, Note};
    use notify_rust::{Hint, Notification};

    pub fn send(note: Note) {
        let mut n = Notification::new();
        n.appname("Strobes").summary(&note.title).body(&plain(&note.body)).icon("strobes-desktop");
        if note.has_sound {
            n.hint(Hint::SoundName("message-new-instant".into()));
        }
        if let Some(p) = &note.place {
            n.action("default", "Open");
            if p.approval_id.is_some() {
                n.action("approve", "Approve").action("reject", "Reject");
            }
        }
        let Ok(shown) = n.show() else { return };
        let Some(id) = note.place.map(|p| p.id()) else { return };
        // Until it is gone, which ends this thread.
        shown.wait_for_action(|action: &str| {
            if action != "__closed" {
                tell(&id, action);
            }
        });
    }

    /// The desktop reads tags in it, and what an agent wrote may have some.
    fn plain(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }
}

#[cfg(windows)]
mod other {
    use super::{tell, Note};
    use tauri_winrt_notification::{Sound, Toast};

    pub fn send(note: Note) {
        // Windows shows only what an installed app sends, by its id.
        let id = if cfg!(debug_assertions) { Toast::POWERSHELL_APP_ID } else { "co.strobes.agents.desktop" };
        let mut toast = Toast::new(id).title(&note.title).text1(&note.body).sound(note.has_sound.then_some(Sound::Default));
        if let Some(p) = note.place {
            if p.approval_id.is_some() {
                toast = toast.add_button("Approve", "approve").add_button("Reject", "reject");
            }
            let id = p.id();
            toast = toast.on_activated(move |action| {
                tell(&id, action.as_deref().unwrap_or(""));
                Ok(())
            });
        }
        let _ = toast.show();
        // It answers for as long as it is there.
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_says_where_it_leads() {
        let mut p = Place { org_id: "o".into(), workspace_id: "w".into(), thread_id: "t".into(), approval_id: Some("a".into()) };
        assert_eq!(Place::read(&format!("{}|x", p.id())), Some(p.clone()));
        p.approval_id = None;
        assert_eq!(Place::read(&p.id()), Some(p));
        assert_eq!(Place::read("|other"), None);
        // Only the button itself approves.
        assert_eq!(["approve", "reject", "com.apple.UNNotificationDefaultActionIdentifier", ""].map(Said::read), [Said::Approve, Said::Reject, Said::Open, Said::Open]);
    }
}
