//! Native desktop file choosers. Only the host owns OS resources.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos", test))]
use super::FileFilter;
use super::{
    FileDialogKind as Kind, FileDialogOutcome as Outcome, FileDialogProvider,
    FileDialogRequest as Request, FileDialogRequestId as Id,
};
use crate::worker::{join_worker, lock_recover};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, mpsc},
    thread,
};

const CAPACITY: usize = 16;
type Ticket = Arc<Mutex<State>>;
type Runner = Arc<dyn Fn(&Request, &Ticket) -> Outcome + Send + Sync>;
#[derive(Default)]
struct State {
    cancelled: bool,
    outcome: Option<Outcome>,
    #[cfg(target_os = "linux")]
    waiter: Option<std::task::Waker>,
}

/// Opt-in native dialogs. Windows and Linux serialize requests on a bounded
/// worker. AppKit runs a modal event loop on the calling main thread.
/// Cancelling always revokes delivery, even if a native panel is still visible.
pub struct NativeFileDialogProvider {
    wake: Arc<dyn Fn() + Send + Sync>,
    tickets: BTreeMap<Id, Ticket>,
    sender: Option<mpsc::SyncSender<(Request, Ticket)>>,
    worker: Option<thread::JoinHandle<()>>,
    runner: Option<Runner>,
}

impl fmt::Debug for NativeFileDialogProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeFileDialogProvider")
            .field("pending", &self.tickets.len())
            .finish_non_exhaustive()
    }
}
impl Default for NativeFileDialogProvider {
    fn default() -> Self {
        Self::new()
    }
}
impl NativeFileDialogProvider {
    pub fn new() -> Self {
        Self::with_wakeup(|| {})
    }
    pub fn with_wakeup(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Arc::new(wake),
            tickets: BTreeMap::new(),
            sender: None,
            worker: None,
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            runner: Some(Arc::new(run_native)),
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            runner: None,
        }
    }

    fn enqueue(&mut self, runner: Runner, request: &Request, ticket: Ticket) -> bool {
        if self.sender.is_none() {
            let (tx, rx) = mpsc::sync_channel::<(Request, Ticket)>(CAPACITY);
            let wake = self.wake.clone();
            let Ok(worker) = thread::Builder::new()
                .name("fret-file-dialog".into())
                .spawn(move || {
                    for (request, ticket) in rx {
                        if lock_recover(&ticket).cancelled {
                            continue;
                        }
                        let outcome = runner(&request, &ticket);
                        {
                            let mut state = lock_recover(&ticket);
                            if state.cancelled {
                                continue;
                            }
                            state.outcome = Some(outcome);
                        }
                        wake();
                    }
                })
            else {
                return false;
            };
            self.worker = Some(worker);
            self.sender = Some(tx);
        }
        self.sender
            .as_ref()
            .is_some_and(|tx| tx.try_send((request.clone(), ticket)).is_ok())
    }
}

impl FileDialogProvider for NativeFileDialogProvider {
    fn is_supported(&self, _: Kind) -> bool {
        self.runner.is_some() || cfg!(target_os = "macos")
    }
    fn open(&mut self, id: Id, request: &Request) -> bool {
        if self.tickets.len() >= CAPACITY || self.tickets.contains_key(&id) {
            return false;
        }
        let ticket = Ticket::default();
        if let Some(run) = self.runner.clone() {
            if !self.enqueue(run, request, ticket.clone()) {
                return false;
            }
        } else {
            #[cfg(target_os = "macos")]
            {
                let outcome = run_panel(request);
                lock_recover(&ticket).outcome = Some(outcome);
                (self.wake)();
            }
            #[cfg(not(target_os = "macos"))]
            return false;
        }
        self.tickets.insert(id, ticket);
        true
    }
    fn cancel(&mut self, id: Id) {
        if let Some(ticket) = self.tickets.remove(&id) {
            let mut state = lock_recover(&ticket);
            state.cancelled = true;
            #[cfg(target_os = "linux")]
            if let Some(waiter) = state.waiter.take() {
                drop(state);
                waiter.wake();
            }
        }
    }
    fn poll_completed(&mut self) -> Vec<(Id, Outcome)> {
        let mut results = Vec::new();
        self.tickets.retain(|&id, ticket| {
            if let Some(outcome) = lock_recover(ticket).outcome.take() {
                results.push((id, outcome));
                false
            } else {
                true
            }
        });
        results
    }
}
impl Drop for NativeFileDialogProvider {
    fn drop(&mut self) {
        while let Some(&id) = self.tickets.keys().next() {
            self.cancel(id);
        }
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            join_worker(worker);
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn format_win32_filter_specs(filters: &[FileFilter]) -> Vec<(String, String)> {
    filters
        .iter()
        .map(|filter| {
            (
                filter.label().to_owned(),
                filter
                    .extensions()
                    .iter()
                    .map(|ext| format!("*.{ext}"))
                    .collect::<Vec<_>>()
                    .join(";"),
            )
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn run_native(request: &Request, _: &Ticket) -> Outcome {
    use winsafe::{self as w, co, prelude::*};
    fn show(dialog: &impl shell_IFileDialog, request: &Request) -> w::HrResult<bool> {
        use co::FOS;
        let common = FOS::FORCEFILESYSTEM | FOS::PATHMUSTEXIST;
        dialog.SetOptions(
            common
                | match request.kind() {
                    Kind::OpenSingle => FOS::FILEMUSTEXIST,
                    Kind::OpenMultiple => FOS::FILEMUSTEXIST | FOS::ALLOWMULTISELECT,
                    Kind::PickFolder => FOS::FILEMUSTEXIST | FOS::PICKFOLDERS,
                    Kind::Save => FOS::OVERWRITEPROMPT,
                },
        )?;
        if let Some(title) = request.title() {
            dialog.SetTitle(title)?;
        }
        if let Some(name) = request.default_name() {
            dialog.SetFileName(name)?;
        }
        if let Some(dir) = request.default_directory() {
            let folder = w::SHCreateItemFromParsingName::<w::IShellItem>(
                &dir.to_string_lossy(),
                None::<&w::IBindCtx>,
            )?;
            dialog.SetFolder(&folder)?;
        }
        if request.kind() != Kind::PickFolder && !request.filters().is_empty() {
            dialog.SetFileTypes(&format_win32_filter_specs(request.filters()))?;
        }
        dialog.Show(&w::HWND::NULL)
    }
    fn choose(request: &Request) -> w::HrResult<Outcome> {
        let _sta = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE)?;
        let path = |item: w::IShellItem| {
            item.GetDisplayName(co::SIGDN::FILESYSPATH)
                .map(std::path::PathBuf::from)
        };
        let server = co::CLSCTX::INPROC_SERVER;
        let item = if request.kind() == Kind::Save {
            let dialog = w::CoCreateInstance::<w::IFileSaveDialog>(
                &co::CLSID::FileSaveDialog,
                None::<&w::IUnknown>,
                server,
            )?;
            if !show(&dialog, request)? {
                return Ok(Outcome::Cancelled);
            }
            dialog.GetResult()?
        } else {
            let dialog = w::CoCreateInstance::<w::IFileOpenDialog>(
                &co::CLSID::FileOpenDialog,
                None::<&w::IUnknown>,
                server,
            )?;
            if !show(&dialog, request)? {
                return Ok(Outcome::Cancelled);
            }
            if request.kind() == Kind::OpenMultiple {
                return dialog
                    .GetResults()?
                    .iter()?
                    .map(|item| item.and_then(path))
                    .collect::<w::HrResult<Vec<_>>>()
                    .map(Outcome::Selected);
            }
            dialog.GetResult()?
        };
        Ok(Outcome::Selected(vec![path(item)?]))
    }
    choose(request).unwrap_or_else(|error| Outcome::Error(error.to_string()))
}

#[cfg(any(target_os = "linux", test))]
type PortalFilter = (String, Vec<(u32, String)>);
#[cfg(any(target_os = "linux", test))]
fn format_portal_filters(filters: &[FileFilter]) -> Vec<PortalFilter> {
    filters
        .iter()
        .map(|filter| {
            (
                filter.label().to_owned(),
                filter
                    .extensions()
                    .iter()
                    .map(|ext| (0, format!("*.{ext}")))
                    .collect(),
            )
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn decode_uri(uri: &str) -> Result<std::path::PathBuf, &'static str> {
    url::Url::parse(uri)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .ok_or("Expected a local file URI")
}

#[cfg(target_os = "linux")]
fn run_native(request: &Request, ticket: &Ticket) -> Outcome {
    zbus::block_on(portal(request, ticket))
        .unwrap_or_else(|error| Outcome::Error(error.to_string()))
}

#[cfg(target_os = "linux")]
async fn portal(request: &Request, ticket: &Ticket) -> Result<Outcome, Box<dyn std::error::Error>> {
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
    let token = format!("fret_{}", uuid::Uuid::new_v4().simple());
    // Subscribe before opening. A fast response can precede the method reply.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SERVICE)
        .interface(REQUEST)
        .member("Response")
        .build()?;
    let mut responses = MessageStream::for_match_rule(rule, &bus, None).await?;
    let save = request.kind() == Kind::Save;
    let mut options = HashMap::new();
    options.insert("handle_token", Variant::new(token));
    if save {
        if let Some(name) = request.default_name() {
            options.insert("current_name", Variant::new(name));
        }
    } else {
        options.insert(
            "multiple",
            Variant::new(request.kind() == Kind::OpenMultiple),
        );
        options.insert(
            "directory",
            Variant::new(request.kind() == Kind::PickFolder),
        );
    }
    if let Some(dir) = request.default_directory() {
        let mut path = dir.as_os_str().as_bytes().to_owned();
        path.push(0);
        options.insert("current_folder", Variant::new(path));
    }
    if !request.filters().is_empty() && request.kind() != Kind::PickFolder {
        options.insert(
            "filters",
            Variant::new(format_portal_filters(request.filters())),
        );
    }
    if lock_recover(ticket).cancelled {
        return Ok(Outcome::Cancelled);
    }
    let result = bus
        .call_method(
            Some(SERVICE),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileChooser"),
            if save { "SaveFile" } else { "OpenFile" },
            &("", request.title().unwrap_or_default(), options),
        )
        .await?;
    let path: OwnedObjectPath = result.body().deserialize()?;
    loop {
        let message = poll_fn(|cx| {
            let mut state = lock_recover(ticket);
            if state.cancelled {
                return Poll::Ready(None);
            }
            state.waiter = Some(cx.waker().clone());
            drop(state);
            Pin::new(&mut responses).poll_next(cx).map(Some)
        })
        .await;
        let Some(message) = message else {
            bus.call_method(Some(SERVICE), path.as_str(), Some(REQUEST), "Close", &())
                .await?;
            return Ok(Outcome::Cancelled);
        };
        let message = message.ok_or("Portal response stream ended")??;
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
                Ok(Outcome::Selected(
                    uris.iter()
                        .map(|uri| decode_uri(uri))
                        .collect::<Result<_, _>>()?,
                ))
            }
            1 => Ok(Outcome::Cancelled),
            _ => Err("File chooser failed".into()),
        };
    }
}

#[cfg(target_os = "macos")]
fn run_panel(request: &Request) -> Outcome {
    use objc2::{MainThreadMarker, rc::autoreleasepool};
    use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel};
    use objc2_foundation::{NSArray, NSString, NSURL};
    let Some(mtm) = MainThreadMarker::new() else {
        return Outcome::Error("AppKit file panels require the main thread".into());
    };
    autoreleasepool(|_| {
        let open = (request.kind() != Kind::Save).then(|| NSOpenPanel::openPanel(mtm));
        let save;
        let panel: &NSSavePanel = if let Some(chooser) = &open {
            let folder = request.kind() == Kind::PickFolder;
            chooser.setCanChooseFiles(!folder);
            chooser.setCanChooseDirectories(folder);
            chooser.setAllowsMultipleSelection(request.kind() == Kind::OpenMultiple);
            chooser
        } else {
            save = NSSavePanel::savePanel(mtm);
            &save
        };
        if let Some(title) = request.title() {
            panel.setTitle(Some(&NSString::from_str(title)));
        }
        if let Some(name) = request.default_name() {
            panel.setNameFieldStringValue(&NSString::from_str(name));
        }
        if let Some(dir) = request.default_directory() {
            let Some(url) = NSURL::from_path(dir, true, None) else {
                return Outcome::Error("Invalid file panel directory".into());
            };
            panel.setDirectoryURL(Some(&url));
        }
        if !request.filters().is_empty() && request.kind() != Kind::PickFolder {
            let extensions: Vec<_> = request
                .filters()
                .iter()
                .flat_map(FileFilter::extensions)
                .map(|s| NSString::from_str(s))
                .collect();
            // AppKit's extension API avoids a dependency on UniformTypeIdentifiers.
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&extensions)));
        }
        let response = panel.runModal();
        if response == NSModalResponseCancel {
            return Outcome::Cancelled;
        }
        if response != NSModalResponseOK {
            return Outcome::Error("AppKit panel failed".into());
        }
        let paths = if let Some(chooser) = &open {
            chooser
                .URLs()
                .iter()
                .map(|url| url.to_file_path())
                .collect::<Option<Vec<_>>>()
        } else {
            panel
                .URL()
                .and_then(|url| url.to_file_path())
                .map(|path| vec![path])
        };
        paths
            .map(Outcome::Selected)
            .unwrap_or_else(|| Outcome::Error("Invalid file URL".into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::FileDialogService;
    use std::time::{Duration, Instant};

    #[test]
    fn native_filters_and_file_uris_preserve_names() {
        let filters = [FileFilter::new("Pictures", ["PNG", "jpg"]).unwrap()];
        assert_eq!(
            format_win32_filter_specs(&filters),
            [("Pictures".into(), "*.png;*.jpg".into())]
        );
        assert_eq!(
            format_portal_filters(&filters),
            [(
                "Pictures".into(),
                vec![(0, "*.png".into()), (0, "*.jpg".into())]
            )]
        );
        let path = std::env::current_dir().unwrap().join("a b#.png");
        let uri = url::Url::from_file_path(&path).unwrap();
        assert!(uri.as_str().ends_with("a%20b%23.png"));
        assert_eq!(decode_uri(uri.as_str()).unwrap(), path);
        assert!(decode_uri("https://example.org/test").is_err());
    }

    #[test]
    fn cancelled_worker_cannot_wake_or_publish_over_a_later_request() {
        let (wake, woke) = mpsc::channel();
        let (start, started) = mpsc::channel();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let release = barrier.clone();
        let mut provider = NativeFileDialogProvider::with_wakeup(move || wake.send(()).unwrap());
        provider.runner = Some(Arc::new(move |request, _| {
            if request.kind() == Kind::Save {
                start.send(()).unwrap();
                barrier.wait();
            }
            Outcome::Selected(vec!["chosen.png".into()])
        }));
        let mut service = FileDialogService::new(provider);
        let stale = service.open(&Request::save_file()).unwrap();
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(service.cancel(stale));
        let fresh = service.open(&Request::open_file()).unwrap();
        release.wait();
        woke.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(
            service.poll_outcomes(),
            [(fresh, Outcome::Selected(vec!["chosen.png".into()]))]
        );
        assert_eq!(service.pending_count(), 0);
        drop(service);
        assert!(woke.try_recv().is_err());
    }

    #[test]
    fn shutdown_detaches_a_stalled_panel_within_the_worker_budget() {
        let (start, started) = mpsc::channel();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let release = barrier.clone();
        let mut provider = NativeFileDialogProvider::new();
        provider.runner = Some(Arc::new(move |_, _| {
            start.send(()).unwrap();
            barrier.wait();
            Outcome::Cancelled
        }));
        let mut service = FileDialogService::new(provider);
        service.open(&Request::open_file()).unwrap();
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        let now = Instant::now();
        drop(service);
        release.wait();
        assert!(now.elapsed() < crate::worker::SHUTDOWN_TIMEOUT + Duration::from_secs(1));
    }
}
