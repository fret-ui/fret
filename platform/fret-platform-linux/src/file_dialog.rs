//! XDG FileChooser requests bound to a single portal owner.
use crate::worker::lock_recover;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::task::{Context, Waker};

/// One request's cancellation flag and pending response wakeup.
#[derive(Debug, Default)]
pub struct PortalCancelToken {
    cancelled: AtomicBool,
    waiter: Mutex<Option<Waker>>,
}

impl PortalCancelToken {
    /// Wake the response loop so it can close its request on the original owner.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let waiter = lock_recover(&self.waiter).take();
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }

    /// Resolve once [`Self::cancel`] has been called on this token.
    pub async fn wait_cancelled(&self) {
        std::future::poll_fn(|cx| {
            if self.poll_cancelled(cx) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }

    fn poll_cancelled(&self, cx: &Context<'_>) -> bool {
        // Check under the registration lock to avoid losing a concurrent cancel.
        let mut waiter = lock_recover(&self.waiter);
        if self.cancelled.load(Ordering::Acquire) {
            return true;
        }
        *waiter = Some(cx.waker().clone());
        false
    }
}

fn check_portal_owner(owner: &str, old: &str, new: &str) -> Result<(), &'static str> {
    if old == owner && new != owner {
        Err("File chooser portal owner disappeared or changed")
    } else {
        Ok(())
    }
}

/// Operation requested from the native file chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Choose one existing file.
    OpenSingle,
    /// Choose one or more existing files.
    OpenMultiple,
    /// Choose an existing directory.
    PickFolder,
    /// Choose a destination for a new file.
    Save,
}

/// Filter label and the portal's tagged glob or MIME patterns.
pub type PortalFilter = (String, Vec<(u32, String)>);

/// Open a chooser using a fresh caller-provided handle token. Returns the raw
/// selection URIs for host validation or `Ok(None)` on cancellation.
///
/// `parent_window` is an optional XDG portal window identifier (such as
/// `x11:<hex-xid>` or `wayland:<exported-handle>`) used to anchor the dialog.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub fn choose_uris(
    kind: Kind,
    parent_window: Option<&str>,
    title: Option<&str>,
    default_name: Option<&str>,
    default_directory: Option<&std::path::Path>,
    filters: Vec<PortalFilter>,
    handle_token: &str,
    cancel: &PortalCancelToken,
) -> Result<Option<Vec<String>>, String> {
    zbus::block_on(portal(
        kind,
        parent_window,
        title,
        default_name,
        default_directory,
        filters,
        handle_token,
        cancel,
    ))
    .map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
async fn portal(
    kind: Kind,
    parent_window: Option<&str>,
    title: Option<&str>,
    default_name: Option<&str>,
    default_directory: Option<&std::path::Path>,
    filters: Vec<PortalFilter>,
    handle_token: &str,
    cancel: &PortalCancelToken,
) -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
    use std::{
        collections::HashMap, future::poll_fn, os::unix::ffi::OsStrExt, pin::Pin, task::Poll,
    };
    use zbus::{
        MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
        export::futures_core::Stream,
    };
    const SERVICE: &str = "org.freedesktop.portal.Desktop";
    const REQUEST: &str = "org.freedesktop.portal.Request";
    let bus = zbus::connection::Builder::session()
        .method_timeout(std::time::Duration::from_secs(10))
        .build()
        .await?;
    const DBUS: &str = "org.freedesktop.DBus";
    const DBUS_PATH: &str = "/org/freedesktop/DBus";
    let watch = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(DBUS)
        .interface(DBUS)
        .member("NameOwnerChanged")
        .arg(0, SERVICE)
        .build()?;
    let mut owners = MessageStream::for_match_rule(watch, &bus, None).await?;
    // Activate before resolving the unique name. A replacement must never receive
    // the old request's Close or supply a response for the old opening.
    bus.call_method(
        Some(DBUS),
        DBUS_PATH,
        Some(DBUS),
        "StartServiceByName",
        &(SERVICE, 0u32),
    )
    .await?;
    let owner: String = bus
        .call_method(
            Some(DBUS),
            DBUS_PATH,
            Some(DBUS),
            "GetNameOwner",
            &(SERVICE,),
        )
        .await?
        .body()
        .deserialize()?;
    // Subscribe before opening. A fast response can precede the method reply.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(owner.as_str())
        .interface(REQUEST)
        .member("Response")
        .build()?;
    let mut responses = MessageStream::for_match_rule(rule, &bus, None).await?;
    let save = kind == Kind::Save;
    let mut options = HashMap::new();
    options.insert("handle_token", Variant::new(handle_token));
    if save {
        if let Some(name) = default_name {
            options.insert("current_name", Variant::new(name));
        }
    } else {
        options.insert("multiple", Variant::new(kind == Kind::OpenMultiple));
        options.insert("directory", Variant::new(kind == Kind::PickFolder));
    }
    if let Some(dir) = default_directory {
        let mut path = dir.as_os_str().as_bytes().to_owned();
        path.push(0);
        options.insert("current_folder", Variant::new(path));
    }
    if !filters.is_empty() && kind != Kind::PickFolder {
        options.insert("filters", Variant::new(filters));
    }
    if cancel.cancelled.load(Ordering::Acquire) {
        return Ok(None);
    }
    let parent_window = parent_window
        .filter(|id| !id.contains('\0'))
        .unwrap_or_default();
    let result = bus
        .call_method(
            Some(owner.as_str()),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileChooser"),
            if save { "SaveFile" } else { "OpenFile" },
            &(parent_window, title.unwrap_or_default(), options),
        )
        .await?;
    let path: OwnedObjectPath = result.body().deserialize()?;
    loop {
        let event = poll_fn(|cx| {
            if cancel.poll_cancelled(cx) {
                return Poll::Ready(None);
            }
            if let Poll::Ready(message) = Pin::new(&mut owners).poll_next(cx) {
                return Poll::Ready(Some((true, message)));
            }
            Pin::new(&mut responses)
                .poll_next(cx)
                .map(|message| Some((false, message)))
        })
        .await;
        let Some((owner_event, message)) = event else {
            // Best-effort close: the portal may already have closed and removed
            // the Request object (returning `UnknownObject`) during cancellation.
            let _ = bus
                .call_method(
                    Some(owner.as_str()),
                    path.as_str(),
                    Some(REQUEST),
                    "Close",
                    &(),
                )
                .await;
            return Ok(None);
        };
        let message = message.ok_or("Portal bus disconnected")??;
        if owner_event {
            let (_, old, new): (String, String, String) = message.body().deserialize()?;
            check_portal_owner(&owner, &old, &new)?;
            continue;
        }
        if message
            .header()
            .path()
            .is_none_or(|p| p.as_str() != path.as_str())
        {
            continue;
        }
        let (status, mut result): (u32, HashMap<String, OwnedVariant>) =
            message.body().deserialize()?;
        return match status {
            0 => {
                let uris =
                    Vec::<String>::try_from(result.remove("uris").ok_or("Missing portal URIs")?)?;
                Ok(Some(uris))
            }
            1 => Ok(None),
            _ => Err("File chooser failed".into()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    #[test]
    fn owner_loss_and_host_cancel_end_the_portal_wait() {
        assert!(check_portal_owner(":1.2", "", ":1.2").is_ok());
        for next in ["", ":1.3"] {
            assert!(check_portal_owner(":1.2", ":1.2", next).is_err());
        }
        struct Wait(mpsc::Sender<()>);
        impl std::task::Wake for Wait {
            fn wake(self: Arc<Self>) {
                self.0.send(()).unwrap();
            }
        }
        let (tx, rx) = mpsc::channel();
        let waker = std::task::Waker::from(Arc::new(Wait(tx)));
        let cx = std::task::Context::from_waker(&waker);
        let token = PortalCancelToken::default();
        assert!(!token.poll_cancelled(&cx));
        token.cancel();
        rx.try_recv().unwrap();
        assert!(token.poll_cancelled(&cx));
        token.cancel();
        assert!(rx.try_recv().is_err());
    }
}
