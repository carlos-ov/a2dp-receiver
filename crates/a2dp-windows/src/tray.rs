//! Tray icon, menu, tooltip, and balloons.
//!
//! Port of the tray part of `BluetoothAudioReceiver.App.App`:
//!
//! - A left click or a balloon click asks the app to show the window.
//! - The context menu has a disabled source header, one item per source, Open,
//!   Reconnect, Start with Windows, and Exit. A connected source is checked and
//!   disconnects when chosen; a disconnected source connects when chosen. The
//!   startup item is checked from the latest status.
//! - The tooltip follows the aggregate connection state and is truncated to 63
//!   characters, the upstream limit.
//! - Balloons are shown for 5 seconds with the upstream information/warning
//!   mapping.
//! - Icon creation is retried five times, one second apart. If every attempt
//!   fails, the app receives [`TrayEvent::CreationFailed`] and can show the
//!   window instead.
//!
//! The menu is rebuilt from the latest status every time it opens, so per-source
//! entries do not need stable identifiers across updates. The tray owns a hidden
//! Win32 window and a dedicated message loop. Commands from the app arrive over
//! a channel and are applied by posting a wake message to that loop; no UI call
//! is made from the app thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use thiserror::Error;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_HREDRAW, CS_VREDRAW, CheckMenuItem, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, HCURSOR, HICON, HMENU, IDI_APPLICATION, LoadIconW,
    MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, UnregisterClassW,
    WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_NCCREATE, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

use super::com::Hresult;

const TRAY_CLASS_PREFIX: &str = "A2DPReceiver.Tray";
const TRAY_WINDOW_TITLE: &str = "A2DP Receiver tray";
const TRAY_ICON_ID: u32 = 1;
const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;
const TRAY_WAKE_MESSAGE: u32 = WM_APP + 2;
const MENU_HEADER: usize = 1;
const MENU_OPEN: usize = 2;
const MENU_RECONNECT: usize = 3;
const MENU_STARTUP: usize = 4;
const MENU_EXIT: usize = 5;
const MENU_DEVICE_BASE: usize = 100;
const TRAY_TOOLTIP_LIMIT: usize = 63;
const TRAY_CREATION_ATTEMPTS: usize = 5;
const TRAY_RETRY_DELAY: Duration = Duration::from_secs(1);
const BALLOON_TIMEOUT_MS: u32 = 5000;

/// The localized menu labels the tray needs. The app owns the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    /// The Open item.
    pub open: String,
    /// The Reconnect item.
    pub reconnect: String,
    /// The Start with Windows item.
    pub start_with_windows: String,
    /// The Exit item.
    pub exit: String,
}

/// One source entry in the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayDevice {
    /// The Windows device ID used by the app to route the action.
    pub id: String,
    /// The localized menu label, for example `Pixel (Connected)`.
    pub label: String,
    /// Whether the source is connected. Connected entries are checked and
    /// disconnect when chosen.
    pub connected: bool,
}

/// The mutable tray presentation state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatus {
    /// The full tooltip, already localized and formatted by the app.
    pub tooltip: String,
    /// The source header, already localized and formatted by the app.
    pub device_header: String,
    /// Whether Start with Windows is currently enabled.
    pub startup_enabled: bool,
    /// The sources shown in the menu, in display order.
    pub devices: Vec<TrayDevice>,
}

/// The balloon icon kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalloonKind {
    /// Informational balloon.
    Info,
    /// Warning balloon.
    Warning,
    /// Error balloon.
    Error,
}

/// An event from the tray to the app.
#[derive(Debug)]
pub enum TrayEvent {
    /// The user asked to show the window (left click or balloon click).
    Open,
    /// The user chose Reconnect.
    Reconnect,
    /// The user chose one source: connect it when `connect` is true, otherwise
    /// disconnect it.
    DeviceAction {
        /// The Windows device ID.
        id: String,
        /// The requested action.
        connect: bool,
    },
    /// The user chose Start with Windows.
    ToggleStartup,
    /// The user chose Exit.
    Exit,
    /// The icon could not be added after every retry; show the window instead.
    CreationFailed(TrayError),
}

/// A failure while creating or updating the tray.
#[derive(Debug, Error)]
pub enum TrayError {
    /// The window class could not be registered.
    #[error("could not register the tray window class (Win32 error {0})")]
    RegisterClass(u32),

    /// The hidden window could not be created.
    #[error("could not create the tray window: {0}")]
    CreateWindow(Hresult),

    /// The popup menu could not be created or populated.
    #[error("could not build the tray menu: {0}")]
    Menu(Hresult),

    /// The system icon could not be loaded.
    #[error("could not load the tray icon: {0}")]
    Icon(Hresult),

    /// The icon could not be added after every retry.
    #[error("could not add the tray icon: {0}")]
    AddIcon(Hresult),

    /// The tray thread could not be started.
    #[error("could not start the tray thread: {0}")]
    Thread(#[source] std::io::Error),

    /// The tray window did not become ready in time.
    #[error("the tray thread did not become ready in time")]
    StartupTimeout,
}

enum TrayCommand {
    SetStatus(TrayStatus),
    ShowBalloon {
        title: String,
        text: String,
        kind: BalloonKind,
    },
    Shutdown,
}

/// The running tray. Dropping it removes the icon and stops the thread.
#[derive(Debug)]
pub struct Tray {
    commands: Sender<TrayCommand>,
    window: Arc<AtomicIsize>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    /// Creates the tray window and starts the icon retries.
    ///
    /// Returns as soon as the hidden window exists. Icon creation continues on
    /// the tray thread; a failure arrives as [`TrayEvent::CreationFailed`].
    pub fn start(
        labels: TrayLabels,
        status: TrayStatus,
        events: Sender<TrayEvent>,
    ) -> Result<Self, TrayError> {
        let (command_sender, command_receiver) = unbounded();
        let (ready_sender, ready_receiver) = std::sync::mpsc::sync_channel(1);
        let window = Arc::new(AtomicIsize::new(0));
        let shutdown = Arc::new(AtomicBool::new(false));

        let thread_window = window.clone();
        let thread_shutdown = shutdown.clone();
        let thread = std::thread::Builder::new()
            .name("a2dp-tray".to_owned())
            .spawn(move || {
                run_tray(
                    labels,
                    status,
                    events,
                    command_receiver,
                    thread_window,
                    thread_shutdown,
                    ready_sender,
                );
            })
            .map_err(TrayError::Thread)?;

        match ready_receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                commands: command_sender,
                window,
                shutdown,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                shutdown.store(true, Ordering::SeqCst);
                // Do not join: the thread may still be inside window creation.
                // The shutdown flag makes it clean up as soon as it can.
                drop(thread);
                Err(TrayError::StartupTimeout)
            }
        }
    }

    /// Replaces the tooltip, menu header, and startup check.
    pub fn set_status(&self, status: TrayStatus) {
        let _ = self.commands.send(TrayCommand::SetStatus(status));
        self.wake();
    }

    /// Shows a balloon. The tray applies the 5 s duration and the icon kind.
    pub fn show_balloon(
        &self,
        title: impl Into<String>,
        text: impl Into<String>,
        kind: BalloonKind,
    ) {
        let _ = self.commands.send(TrayCommand::ShowBalloon {
            title: title.into(),
            text: text.into(),
            kind,
        });
        self.wake();
    }

    fn wake(&self) {
        let window = self.window.load(Ordering::SeqCst);
        if window == 0 {
            return;
        }
        // SAFETY: the handle is the tray window while it exists. A failed post
        // means the tray is shutting down, which is harmless.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(window as *mut _)),
                TRAY_WAKE_MESSAGE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = self.commands.send(TrayCommand::Shutdown);
        self.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_tray(
    labels: TrayLabels,
    status: TrayStatus,
    events: Sender<TrayEvent>,
    commands: Receiver<TrayCommand>,
    window: Arc<AtomicIsize>,
    shutdown: Arc<AtomicBool>,
    ready: std::sync::mpsc::SyncSender<Result<(), TrayError>>,
) {
    let instance = match module_instance() {
        Ok(instance) => instance,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };

    let class_name = format!("{TRAY_CLASS_PREFIX}.{}", std::process::id());
    let class_name_wide = wide(&class_name);
    let class_name_ptr = PCWSTR(class_name_wide.as_ptr());

    let icon = match load_icon() {
        Ok(icon) => icon,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };

    let mut context = Box::new(TrayContext {
        events,
        commands,
        labels,
        status,
        icon,
        nid: zeroed_notify_icon_data(),
        window: HWND::default(),
        window_slot: window,
        added: false,
    });

    match create_window(instance, class_name_ptr, &mut context) {
        Ok(hwnd) => {
            context.window = hwnd;
            context.nid.hWnd = hwnd;
            context.nid.uID = TRAY_ICON_ID;
            context.nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            context.nid.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
            context.nid.hIcon = context.icon;
            copy_into(
                &mut context.nid.szTip,
                &context.status.tooltip,
                TRAY_TOOLTIP_LIMIT,
            );
            context.window_slot.store(hwnd.0 as isize, Ordering::SeqCst);
        }
        Err(error) => {
            let _ = ready.send(Err(error));
            cleanup(&mut context);
            unregister_class(class_name_ptr, instance);
            return;
        }
    }

    let _ = ready.send(Ok(()));

    if shutdown.load(Ordering::SeqCst) {
        cleanup(&mut context);
        destroy_window(context.window);
        unregister_class(class_name_ptr, instance);
        return;
    }

    if !add_icon_with_retries(&mut context, &shutdown) {
        cleanup(&mut context);
        destroy_window(context.window);
        unregister_class(class_name_ptr, instance);
        return;
    }

    run_message_loop();

    cleanup(&mut context);
    unregister_class(class_name_ptr, instance);
    // The box is dropped here, after the window and its callbacks are gone.
}

struct TrayContext {
    events: Sender<TrayEvent>,
    commands: Receiver<TrayCommand>,
    labels: TrayLabels,
    status: TrayStatus,
    icon: HICON,
    nid: NOTIFYICONDATAW,
    window: HWND,
    window_slot: Arc<AtomicIsize>,
    added: bool,
}

fn module_instance() -> Result<HINSTANCE, TrayError> {
    // SAFETY: a null module handle requests the current executable.
    let module =
        unsafe { GetModuleHandleW(None) }.map_err(|error| TrayError::CreateWindow(error.into()))?;
    Ok(HINSTANCE(module.0))
}

fn load_icon() -> Result<HICON, TrayError> {
    // SAFETY: `IDI_APPLICATION` is a shared system icon. Shared icons are not
    // destroyed, which matches the upstream fallback to SystemIcons.Application.
    unsafe { LoadIconW(None, IDI_APPLICATION) }.map_err(|error| TrayError::Icon(error.into()))
}

fn build_menu(labels: &TrayLabels, status: &TrayStatus) -> Result<HMENU, TrayError> {
    // SAFETY: the menu is created and populated on the tray thread.
    let menu = unsafe { CreatePopupMenu() }.map_err(|error| TrayError::Menu(error.into()))?;

    if let Err(error) = populate_menu(menu, labels, status) {
        // SAFETY: the menu was created above and is destroyed once here.
        let _ = unsafe { DestroyMenu(menu) };
        return Err(error);
    }

    Ok(menu)
}

fn populate_menu(menu: HMENU, labels: &TrayLabels, status: &TrayStatus) -> Result<(), TrayError> {
    let header = wide(&status.device_header);
    let open = wide(&labels.open);
    let reconnect = wide(&labels.reconnect);
    let startup = wide(&labels.start_with_windows);
    let exit = wide(&labels.exit);

    // SAFETY: all strings are valid and owned for the duration of each call.
    unsafe {
        AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            MENU_HEADER,
            PCWSTR(header.as_ptr()),
        )
        .map_err(|error| TrayError::Menu(error.into()))?;
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())
            .map_err(|error| TrayError::Menu(error.into()))?;

        for (index, device) in status.devices.iter().enumerate() {
            let label = wide(&device.label);
            let flags = if device.connected {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            AppendMenuW(
                menu,
                flags,
                MENU_DEVICE_BASE + index,
                PCWSTR(label.as_ptr()),
            )
            .map_err(|error| TrayError::Menu(error.into()))?;
        }
        if !status.devices.is_empty() {
            AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())
                .map_err(|error| TrayError::Menu(error.into()))?;
        }

        AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(open.as_ptr()))
            .map_err(|error| TrayError::Menu(error.into()))?;
        AppendMenuW(menu, MF_STRING, MENU_RECONNECT, PCWSTR(reconnect.as_ptr()))
            .map_err(|error| TrayError::Menu(error.into()))?;
        AppendMenuW(menu, MF_STRING, MENU_STARTUP, PCWSTR(startup.as_ptr()))
            .map_err(|error| TrayError::Menu(error.into()))?;
        update_check(menu, status.startup_enabled);
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())
            .map_err(|error| TrayError::Menu(error.into()))?;
        AppendMenuW(menu, MF_STRING, MENU_EXIT, PCWSTR(exit.as_ptr()))
            .map_err(|error| TrayError::Menu(error.into()))?;
    }

    Ok(())
}

fn create_window(
    instance: HINSTANCE,
    class_name: PCWSTR,
    context: &mut TrayContext,
) -> Result<HWND, TrayError> {
    let window_title = wide(TRAY_WINDOW_TITLE);
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: context.icon,
        hCursor: HCURSOR::default(),
        hbrBackground: HBRUSH::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: class_name,
    };

    // SAFETY: the class is fully initialized and stays valid for the call.
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        // SAFETY: reads the thread's last error after the failed registration.
        let error = unsafe { GetLastError() };
        return Err(TrayError::RegisterClass(error.0));
    }

    let context_ptr = std::ptr::addr_of_mut!(*context).cast::<std::ffi::c_void>();

    // SAFETY: the class is registered, the context lives until the window is
    // destroyed, and the title/class strings are valid for the call.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            PCWSTR(window_title.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            Some(context_ptr),
        )
    }
    .map_err(|error| TrayError::CreateWindow(error.into()))
}

fn add_icon_with_retries(context: &mut TrayContext, shutdown: &AtomicBool) -> bool {
    let mut last_error = None;

    for attempt in 1..=TRAY_CREATION_ATTEMPTS {
        if shutdown.load(Ordering::SeqCst) {
            return false;
        }

        // SAFETY: the window and icon handles are valid, and the data structure
        // is fully initialized.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &context.nid) }.as_bool() {
            context.added = true;
            return true;
        }

        // SAFETY: reads the thread's last error after the failed shell call.
        let error = unsafe { GetLastError() };
        last_error = Some(Hresult::new(
            error.0 as i32,
            "Shell_NotifyIconW(NIM_ADD) failed",
        ));

        if attempt < TRAY_CREATION_ATTEMPTS {
            sleep_interruptible(shutdown, TRAY_RETRY_DELAY);
        }
    }

    if let Some(error) = last_error {
        let _ = context
            .events
            .send(TrayEvent::CreationFailed(TrayError::AddIcon(error)));
    }
    false
}

fn run_message_loop() {
    let mut message = zeroed_message();
    loop {
        // SAFETY: the message buffer is valid.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }

        // SAFETY: the message came from GetMessageW.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCCREATE => {
            // SAFETY: lParam points to the CREATESTRUCTW for this creation.
            let create = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !create.is_null() {
                // SAFETY: the create structure is valid during WM_NCCREATE.
                let context = unsafe { (*create).lpCreateParams } as isize;
                // SAFETY: stores the context pointer for later messages.
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, context) };
            }
        }
        TRAY_WAKE_MESSAGE => {
            with_context(hwnd, |context| drain_commands(context, hwnd));
            return LRESULT(0);
        }
        TRAY_CALLBACK_MESSAGE => {
            with_context(hwnd, |context| handle_tray_callback(context, lparam));
            return LRESULT(0);
        }
        WM_CLOSE => {
            // SAFETY: the window belongs to this thread.
            let _ = unsafe { DestroyWindow(hwnd) };
            return LRESULT(0);
        }
        WM_DESTROY => {
            with_context(hwnd, |context| {
                cleanup(context);
                context.window_slot.store(0, Ordering::SeqCst);
            });
            // SAFETY: ends the message loop on this thread.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }

    // SAFETY: the default handler owns every message not handled above.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn with_context(hwnd: HWND, action: impl FnOnce(&mut TrayContext)) {
    // SAFETY: the pointer was stored in WM_NCCREATE and lives until the thread
    // finishes, after the window is destroyed.
    let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayContext;
    if let Some(context) = unsafe { context.as_mut() } {
        action(context);
    }
}

fn drain_commands(context: &mut TrayContext, hwnd: HWND) {
    loop {
        match context.commands.try_recv() {
            Ok(TrayCommand::SetStatus(status)) => {
                context.status = status;
                update_tooltip(context);
            }
            Ok(TrayCommand::ShowBalloon { title, text, kind }) => {
                show_balloon(context, &title, &text, kind);
            }
            Ok(TrayCommand::Shutdown) => {
                // SAFETY: the window belongs to this thread.
                let _ = unsafe { DestroyWindow(hwnd) };
                return;
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => return,
        }
    }
}

fn handle_tray_callback(context: &mut TrayContext, lparam: LPARAM) {
    match lparam.0 as u32 {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT | NIN_BALLOONUSERCLICK => {
            let _ = context.events.send(TrayEvent::Open);
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(context),
        _ => {}
    }
}

fn show_menu(context: &mut TrayContext) {
    let menu = match build_menu(&context.labels, &context.status) {
        Ok(menu) => menu,
        Err(_) => return,
    };

    let mut point = POINT::default();
    // SAFETY: writes the cursor position into `point`.
    let _ = unsafe { GetCursorPos(&mut point) };
    // SAFETY: bringing the hidden window to the foreground lets the menu
    // dismiss properly.
    unsafe {
        let _ = SetForegroundWindow(context.window);
    }

    // SAFETY: the menu and window are valid. TPM_RETURNCMD returns the chosen
    // identifier instead of posting WM_COMMAND.
    let command = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            Some(0),
            context.window,
            None,
        )
    };
    // SAFETY: the documented workaround for a menu that stays visible.
    let _ = unsafe { PostMessageW(Some(context.window), WM_NULL, WPARAM(0), LPARAM(0)) };

    let selected = command.0 as usize;
    if let Some(event) = device_action(selected, &context.status.devices) {
        let _ = context.events.send(event);
    } else {
        match selected {
            MENU_OPEN => {
                let _ = context.events.send(TrayEvent::Open);
            }
            MENU_RECONNECT => {
                let _ = context.events.send(TrayEvent::Reconnect);
            }
            MENU_STARTUP => {
                let _ = context.events.send(TrayEvent::ToggleStartup);
            }
            MENU_EXIT => {
                let _ = context.events.send(TrayEvent::Exit);
            }
            _ => {}
        }
    }

    // SAFETY: the menu was created above and is destroyed once here.
    let _ = unsafe { DestroyMenu(menu) };
}

/// Maps a selected dynamic menu identifier to a source action.
fn device_action(selected: usize, devices: &[TrayDevice]) -> Option<TrayEvent> {
    let index = selected.checked_sub(MENU_DEVICE_BASE)?;
    let device = devices.get(index)?;
    Some(TrayEvent::DeviceAction {
        id: device.id.clone(),
        connect: !device.connected,
    })
}

fn update_check(menu: HMENU, enabled: bool) {
    let checked = if enabled { MF_CHECKED } else { MF_UNCHECKED };
    // SAFETY: the menu handle is valid.
    unsafe {
        let _ = CheckMenuItem(menu, MENU_STARTUP as u32, (MF_BYCOMMAND | checked).0);
    }
}

fn update_tooltip(context: &mut TrayContext) {
    if !context.added {
        return;
    }

    copy_into(
        &mut context.nid.szTip,
        &context.status.tooltip,
        TRAY_TOOLTIP_LIMIT,
    );
    context.nid.uFlags = NIF_TIP;
    // SAFETY: the icon was added with this structure.
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &context.nid) };
}

fn show_balloon(context: &mut TrayContext, title: &str, text: &str, kind: BalloonKind) {
    if !context.added {
        return;
    }

    copy_into(&mut context.nid.szInfoTitle, title, 63);
    copy_into(&mut context.nid.szInfo, text, 255);
    context.nid.uFlags = NIF_INFO;
    context.nid.dwInfoFlags = match kind {
        BalloonKind::Info => NIIF_INFO,
        BalloonKind::Warning => NIIF_WARNING,
        BalloonKind::Error => NIIF_ERROR,
    };
    context.nid.Anonymous = NOTIFYICONDATAW_0 {
        uTimeout: BALLOON_TIMEOUT_MS,
    };

    // SAFETY: the icon was added with this structure.
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &context.nid) };
}

fn cleanup(context: &mut TrayContext) {
    if context.added {
        // SAFETY: the icon was added with this structure.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &context.nid) };
        context.added = false;
    }
}

fn destroy_window(window: HWND) {
    if !window.is_invalid() {
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { DestroyWindow(window) };
    }
}

fn unregister_class(class_name: PCWSTR, instance: HINSTANCE) {
    // SAFETY: the class was registered by this thread.
    let _ = unsafe { UnregisterClassW(class_name, Some(instance)) };
}

fn sleep_interruptible(shutdown: &AtomicBool, duration: Duration) {
    let deadline = std::time::Instant::now() + duration;
    while !shutdown.load(Ordering::SeqCst) {
        let now = std::time::Instant::now();
        if now >= deadline {
            return;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

fn zeroed_notify_icon_data() -> NOTIFYICONDATAW {
    // SAFETY: `NOTIFYICONDATAW` is valid when every field is zero.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data
}

fn zeroed_message() -> MSG {
    // SAFETY: `MSG` is valid when every field is zero.
    unsafe { std::mem::zeroed() }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies `value` into a fixed UTF-16 buffer, truncated to `max_chars` Unicode
/// scalar values and the buffer's capacity, and null-terminates it.
///
/// The final truncation never leaves half of a surrogate pair behind.
fn copy_into(destination: &mut [u16], value: &str, max_chars: usize) {
    let truncated: String = value.chars().take(max_chars).collect();
    let mut encoded: Vec<u16> = truncated.encode_utf16().collect();
    let max_units = destination.len().saturating_sub(1);

    if encoded.len() > max_units {
        encoded.truncate(max_units);
        if encoded
            .last()
            .is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
        {
            encoded.pop();
        }
    }

    let count = encoded.len();
    destination[..count].copy_from_slice(&encoded);
    if let Some(last) = destination.get_mut(count) {
        *last = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BalloonKind, MENU_DEVICE_BASE, MENU_EXIT, TRAY_TOOLTIP_LIMIT, TrayDevice, TrayEvent,
        TrayLabels, TrayStatus, copy_into, device_action,
    };

    fn labels() -> TrayLabels {
        TrayLabels {
            open: "Open".to_owned(),
            reconnect: "Reconnect".to_owned(),
            start_with_windows: "Start with Windows".to_owned(),
            exit: "Exit".to_owned(),
        }
    }

    fn devices() -> Vec<TrayDevice> {
        vec![
            TrayDevice {
                id: "id-1".to_owned(),
                label: "Pixel (Connected)".to_owned(),
                connected: true,
            },
            TrayDevice {
                id: "id-2".to_owned(),
                label: "iPhone (Waiting for the device)".to_owned(),
                connected: false,
            },
        ]
    }

    #[test]
    fn the_default_tray_status_is_representable() {
        let status = TrayStatus {
            tooltip: format!("A2DP Receiver - {}", "a".repeat(100)),
            device_header: "No device".to_owned(),
            startup_enabled: false,
            devices: devices(),
        };
        let labels = labels();

        assert_eq!(labels.exit, "Exit");
        assert!(!status.startup_enabled);
        assert_eq!(status.devices.len(), 2);
        assert!(status.tooltip.len() > TRAY_TOOLTIP_LIMIT);
    }

    #[test]
    fn a_connected_source_disconnects_and_a_waiting_source_connects() {
        assert!(matches!(
            device_action(MENU_DEVICE_BASE, &devices()),
            Some(TrayEvent::DeviceAction { id, connect: false }) if id == "id-1"
        ));
        assert!(matches!(
            device_action(MENU_DEVICE_BASE + 1, &devices()),
            Some(TrayEvent::DeviceAction { id, connect: true }) if id == "id-2"
        ));
    }

    #[test]
    fn standard_and_out_of_range_menu_ids_are_not_source_actions() {
        assert!(device_action(MENU_EXIT, &devices()).is_none());
        assert!(device_action(0, &devices()).is_none());
        assert!(device_action(MENU_DEVICE_BASE + 2, &devices()).is_none());
        assert!(device_action(MENU_DEVICE_BASE, &[]).is_none());
    }

    #[test]
    fn a_short_tooltip_is_copied_and_terminated() {
        let mut buffer = [0xFFFFu16; 128];
        copy_into(&mut buffer, "short", TRAY_TOOLTIP_LIMIT);

        assert_eq!(buffer[0], u16::from(b's'));
        assert_eq!(buffer[5], 0);
    }

    #[test]
    fn the_tooltip_is_truncated_to_the_upstream_limit() {
        let long = "a".repeat(100);
        let mut buffer = [0xFFFFu16; 128];
        copy_into(&mut buffer, &long, TRAY_TOOLTIP_LIMIT);

        assert_eq!(buffer[TRAY_TOOLTIP_LIMIT], 0);
        assert_eq!(buffer[TRAY_TOOLTIP_LIMIT - 1], u16::from(b'a'));
    }

    #[test]
    fn a_truncated_surrogate_pair_is_dropped_whole() {
        let mut buffer = [0xFFFFu16; 4];
        copy_into(&mut buffer, "😀😀", 63);

        assert_eq!(buffer[0], 0xD83D);
        assert_eq!(buffer[1], 0xDE00);
        assert_eq!(buffer[2], 0);
    }

    #[test]
    fn the_balloon_kinds_are_distinct() {
        assert_ne!(BalloonKind::Info, BalloonKind::Warning);
        assert_ne!(BalloonKind::Warning, BalloonKind::Error);
        assert_ne!(BalloonKind::Info, BalloonKind::Error);
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::{BalloonKind, Tray, TrayEvent, TrayLabels, TrayStatus};
    use crossbeam_channel::{RecvTimeoutError, unbounded};
    use std::time::Duration;

    #[test]
    #[ignore = "requires the Windows shell (Explorer) and an interactive session"]
    fn the_tray_icon_can_be_created_updated_and_removed() {
        let (events, receiver) = unbounded();
        let labels = TrayLabels {
            open: "Open".to_owned(),
            reconnect: "Reconnect".to_owned(),
            start_with_windows: "Start with Windows".to_owned(),
            exit: "Exit".to_owned(),
        };
        let status = TrayStatus {
            tooltip: "A2DP Receiver - integration test".to_owned(),
            device_header: "Source: test".to_owned(),
            startup_enabled: true,
            devices: Vec::new(),
        };

        let tray = Tray::start(labels, status, events).expect("tray start");

        // Give the shell time to accept the icon. A creation failure arrives on
        // the event channel; any other event is not expected here.
        match receiver.recv_timeout(Duration::from_secs(2)) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(TrayEvent::CreationFailed(error)) => panic!("tray creation failed: {error}"),
            Ok(other) => panic!("unexpected tray event: {other:?}"),
            Err(error) => panic!("tray channel closed: {error}"),
        }

        tray.set_status(TrayStatus {
            tooltip: "A2DP Receiver - updated".to_owned(),
            device_header: "Source: updated".to_owned(),
            startup_enabled: false,
            devices: Vec::new(),
        });
        tray.show_balloon(
            "A2DP Receiver",
            "Integration test balloon.",
            BalloonKind::Info,
        );
        std::thread::sleep(Duration::from_millis(500));

        drop(tray);
    }
}
