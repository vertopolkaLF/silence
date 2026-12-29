//! One DirectX device for the tray's three windows. The supervisor owns the
//! mailbox across renderer lifetimes, including commands sent during teardown.

use super::{OverlayAssets, OverlayView, native_overlay, volume, volume_popup};
use crate::volume_osd::{self, Command as VolumeCommand};
use anyhow::{Context as _, Result};
use flume::{Receiver, Sender};
use futures_util::future::{Either, select};
use gpui::{
    App, Application, AsyncApp, GraphicalEnvironment, QuitMode, WindowHandle, WindowingRequest,
};
use gpui_windows::WindowsPlatform;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// Keep bursts of wheel events, repeated tray clicks and short mute toggles hot.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BATCH: usize = 32;
const RETRY_DELAY: Duration = Duration::from_millis(150);

pub(crate) enum Command {
    Refresh,
    SurfaceReady,
    Volume(Box<VolumeCommand>),
    CheckIdle,
    Shutdown,
}

impl Command {
    fn needs_renderer(&self) -> bool {
        match self {
            Self::Refresh => native_overlay::wants_window(),
            Self::Volume(command) => {
                command.needs_window()
                    || matches!(
                        &**command,
                        VolumeCommand::Popup(crate::volume_popup::PopupCommand::Show { request, .. })
                            if request.is_current()
                    )
            }
            _ => false,
        }
    }

    // Reopening a discrete GPU on every short interaction can take longer
    // than the entrance animation. WARP is quick for small cards, while
    // persistent animations and large surfaces benefit from the GPU.
    fn prefer_warp(&self) -> bool {
        match self {
            Self::Refresh => native_overlay::snapshot().is_some_and(|s| {
                s.settings.visibility != "Always"
                    && !s.positioning
                    && s.settings.scale <= 150
                    && !matches!(s.settings.theme.as_str(), "Radar" | "Terminal" | "Silk")
            }),
            Self::Volume(command) => match &**command {
                VolumeCommand::Show { style, content } => {
                    style.scale <= 1.5 && !(style.while_muted && content.is_muted())
                }
                // The mixer is an interactive, potentially screen-height surface.
                VolumeCommand::Popup(_) => false,
                _ => false,
            },
            _ => false,
        }
    }
}

impl VolumeCommand {
    fn needs_window(&self) -> bool {
        matches!(
            self,
            Self::Show { .. } | Self::Prepare | Self::Positioning(true)
        )
    }
}

struct Runtime {
    sender: Sender<Command>,
    thread: JoinHandle<()>,
}

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);

pub(crate) fn sender() -> Result<Sender<Command>> {
    let mut runtime = RUNTIME.lock().unwrap();
    if let Some(active) = runtime.as_ref().filter(|r| !r.thread.is_finished()) {
        return Ok(active.sender.clone());
    }
    let (sender, receiver) = flume::unbounded();
    let thread = thread::Builder::new()
        .name("silence-overlay".into())
        .spawn(move || supervise(receiver))
        .context("start overlay supervisor")?;
    *runtime = Some(Runtime {
        sender: sender.clone(),
        thread,
    });
    Ok(sender)
}

pub(crate) fn volume_command(command: VolumeCommand) {
    let command = Command::Volume(Box::new(command));
    if command.needs_renderer() {
        match sender() {
            Ok(tx) => {
                let _ = tx.send(command);
            }
            Err(error) => super::report_failure("volume OSD", &error),
        }
    } else if let Some(runtime) = RUNTIME.lock().unwrap().as_ref() {
        let _ = runtime.sender.send(command);
    }
}

// A GPUI timer or loss of popup focus can hide a card without a tray command.
pub(crate) fn check_idle() {
    if let Some(runtime) = RUNTIME.lock().unwrap().as_ref() {
        let _ = runtime.sender.send(Command::CheckIdle);
    }
}

pub(crate) fn shutdown() {
    let runtime = RUNTIME.lock().unwrap().take();
    if let Some(runtime) = runtime {
        let _ = runtime.sender.send(Command::Shutdown);
        let _ = runtime.thread.join();
    }
}

fn supervise(receiver: Receiver<Command>) {
    let mut replay = None;
    'supervisor: while let Some(first) = replay.take().or_else(|| receiver.recv().ok()) {
        if matches!(first, Command::Shutdown) {
            break;
        }
        if !first.needs_renderer() {
            continue;
        }
        // Only take the wake-up command once GPUI is connected. A transient
        // device/COM startup failure can then retry it in its original FIFO slot.
        let prefer_warp = first.prefer_warp();
        let pending = Arc::new(Mutex::new(Some(first)));
        for attempt in 0..2 {
            let commands = receiver.clone();
            let first = pending.clone();
            // Keep COM and driver TLS isolated from the tray, including on a panic.
            let outcome = thread::Builder::new()
                .name("silence-gpui-surface".into())
                .spawn(move || run(first, commands, prefer_warp && attempt == 0))
                .context("start overlay renderer")
                .and_then(|thread| {
                    thread
                        .join()
                        .unwrap_or_else(|panic| Err(super::surface_panic(panic)))
                });
            native_overlay::suspend_surface();
            volume_osd::detach();
            crate::volume_popup::renderer_stopped();
            super::release_unused_heap_pages();
            match outcome {
                Ok(Exit::Shutdown) => break 'supervisor,
                Ok(Exit::Reconnect(command)) => {
                    // A failed wake never consumed the command. A fresh platform
                    // gets it before any queued updates, hides or replacements.
                    replay = Some(command);
                    break;
                }
                Ok(Exit::Interrupted) => {
                    if native_overlay::wants_window() {
                        native_overlay::reposition();
                    }
                    break;
                }
                Err(error) => {
                    super::report_failure("overlay", &error);
                    if attempt == 0 && pending.lock().unwrap().is_some() {
                        thread::sleep(RETRY_DELAY);
                        continue;
                    }
                    // A persistent microphone indicator must come back without
                    // waiting for another mute change. Never replay a stale OSD.
                    if native_overlay::wants_window() {
                        thread::sleep(Duration::from_secs(1));
                        native_overlay::reposition();
                    }
                    break;
                }
            }
        }
    }
    native_overlay::detach();
}

enum Exit {
    Interrupted,
    Reconnect(Command),
    Shutdown,
}

fn run(
    first: Arc<Mutex<Option<Command>>>,
    receiver: Receiver<Command>,
    prefer_warp: bool,
) -> Result<Exit> {
    let platform = Rc::new(WindowsPlatform::new(false)?);
    platform.set_overlay_warp_preference(prefer_warp);
    let exit = Rc::new(Cell::new(Exit::Interrupted));
    let result = exit.clone();
    // Keep the task scoped to this app. A detached receiver could take a
    // command meant for the next renderer.
    let task = Rc::new(RefCell::new(None));
    let commands = task.clone();
    Application::with_platform(platform.clone())
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(OverlayAssets)
        .run(move |cx| {
            *commands.borrow_mut() = Some(cx.spawn(async move |cx| {
                let mut windows = Windows::default();
                let next = first.lock().unwrap().take().expect("initial command");
                result.set(serve(&mut windows, next, &receiver, &platform, cx).await);
                cx.update(|cx| windows.close(cx));
                if cx.update(|cx| cx.graphical_environment().is_some()) {
                    let _ = suspend(cx).await;
                }
                super::backdrop::shutdown(cx).await;
                cx.update(|cx| cx.quit());
            }));
        });
    task.borrow_mut().take();
    Ok(exit.replace(Exit::Interrupted))
}

async fn serve(
    windows: &mut Windows,
    mut next: Command,
    receiver: &Receiver<Command>,
    platform: &WindowsPlatform,
    cx: &mut AsyncApp,
) -> Exit {
    loop {
        for command in std::iter::once(next)
            .chain(receiver.try_iter())
            .take(MAX_BATCH)
        {
            if matches!(command, Command::Shutdown) {
                return Exit::Shutdown;
            }
            if let Command::Volume(volume) = &command
                && let VolumeCommand::Popup(crate::volume_popup::PopupCommand::Show { request, .. }) = &**volume
                && request.is_current()
            {
                platform.request_overlay_acceleration();
            }
            if cx.update(|cx| windows.prepare(&command, cx)).is_err() {
                // Retry only window creation, before consuming the request.
                // Later hide/update commands stay ordered.
                cx.background_executor().timer(RETRY_DELAY).await;
                if let Err(error) = cx.update(|cx| windows.prepare(&command, cx)) {
                    super::report_failure("overlay window", &error);
                    if matches!(command, Command::Refresh) {
                        windows.retry_mic(cx);
                    }
                    continue;
                }
            }
            if let Err(error) = cx.update(|cx| windows.apply(command, cx)) {
                super::report_failure("overlay command", &error);
            }
        }
        match cx.update(|cx| windows.retire_hidden(cx, Instant::now())) {
            Wait::Retire => {
                // Recreating the App per burst leaves GPUI's pooled line wrappers
                // holding the old text system. Keep one DirectWrite collection,
                // but release the windows, DirectX devices and vsync thread.
                if let Err(error) = suspend(cx).await {
                    super::report_failure("suspend overlay", &error);
                    return Exit::Interrupted;
                }
                super::release_unused_heap_pages();
                next = next_demand(receiver).await;
                if matches!(next, Command::Shutdown) {
                    return Exit::Shutdown;
                }
                if let Err(error) = resume(platform, next.prefer_warp(), cx).await {
                    super::report_failure("resume overlay", &error);
                    return Exit::Reconnect(next);
                }
            }
            Wait::ForCommand(deadline) => {
                if !receiver.is_empty() {
                    // Yield to paint and the native message queue during long bursts.
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                }
                next = next_command(receiver, deadline, cx).await;
            }
        }
    }
}

async fn suspend(cx: &mut AsyncApp) -> Result<()> {
    cx.update(|cx| cx.request_windowing(WindowingRequest::Headless))
        .await
}

async fn resume(platform: &WindowsPlatform, prefer_warp: bool, cx: &mut AsyncApp) -> Result<()> {
    let connect = |warp, cx: &mut AsyncApp| {
        platform.set_overlay_warp_preference(warp);
        cx.update(|cx| {
            cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()))
        })
    };
    if connect(prefer_warp, cx).await.is_err() {
        cx.background_executor().timer(RETRY_DELAY).await;
        connect(false, cx).await?;
    }
    Ok(())
}

async fn next_demand(receiver: &Receiver<Command>) -> Command {
    while let Ok(command) = receiver.recv_async().await {
        if matches!(command, Command::Shutdown) || command.needs_renderer() {
            return command;
        }
    }
    Command::Shutdown
}

async fn next_command(
    receiver: &Receiver<Command>,
    deadline: Option<Instant>,
    cx: &AsyncApp,
) -> Command {
    let receive = receiver.recv_async();
    let incoming = match deadline {
        None => receive.await,
        Some(deadline) => {
            let wait = deadline.saturating_duration_since(Instant::now());
            match select(receive, cx.background_executor().timer(wait)).await {
                Either::Left((event, _)) => event,
                Either::Right(_) => return Command::CheckIdle,
            }
        }
    };
    incoming.unwrap_or(Command::Shutdown)
}

enum Wait {
    Retire,
    ForCommand(Option<Instant>),
}

#[derive(Default)]
struct Windows {
    mic: Option<WindowHandle<OverlayView>>,
    volume: Option<WindowHandle<volume::VolumeView>>,
    mic_retry: Option<gpui::Task<()>>,
    mic_idle: Idle,
    volume_idle: Idle,
    popup_idle: Idle,
}

impl Windows {
    // An indicator can stay requested for hours with no further mute events.
    // Only arm one retry and re-read visibility when the timer fires.
    fn retry_mic(&mut self, cx: &mut AsyncApp) {
        self.mic_retry = Some(cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if native_overlay::wants_window() {
                native_overlay::reposition();
            }
        }));
    }

    fn prepare(&mut self, command: &Command, cx: &mut App) -> Result<()> {
        match command {
            Command::Refresh if self.mic.is_none() => {
                if let Some(snapshot) = native_overlay::snapshot().filter(|s| s.visible) {
                    self.mic = Some(super::open_mic(snapshot, cx)?);
                    self.mic_retry = None;
                }
            }
            Command::Volume(command) if self.volume.is_none() && command.needs_window() => {
                self.volume = Some(volume::open(cx)?);
            }
            _ => {}
        }
        Ok(())
    }

    fn apply(&mut self, command: Command, cx: &mut App) -> Result<()> {
        match command {
            Command::Refresh | Command::SurfaceReady => {
                let Some(snapshot) = native_overlay::snapshot() else {
                    return Ok(());
                };
                let ready = matches!(command, Command::SurfaceReady);
                if let Some(handle) = self.mic {
                    // A hidden window may never get a paint until presented.
                    if snapshot.visible {
                        native_overlay::present(true);
                    }
                    if let Err(error) = handle.update(cx, |view, _, cx| {
                        view.surface_ready |= ready;
                        view.accept(snapshot);
                        cx.notify();
                    }) {
                        self.close_mic(cx);
                        native_overlay::reposition();
                        return Err(error);
                    }
                }
            }
            Command::Volume(command) => match *command {
                VolumeCommand::Popup(popup) => volume_popup::handle(popup, cx),
                event => {
                    if let Some(handle) = self.volume
                        && let Err(error) =
                            handle.update(cx, |view, _, cx| view.on_command(event, cx))
                    {
                        self.close_volume(cx);
                        return Err(error);
                    }
                }
            },
            Command::CheckIdle | Command::Shutdown => {}
        }
        Ok(())
    }

    fn close_mic(&mut self, cx: &mut App) {
        if let Some(handle) = self.mic.take() {
            let _ = handle.update(cx, |view, window, _| {
                view.backdrop = None;
                window.remove_window();
            });
            native_overlay::suspend_surface();
            super::sticker::clear_cache();
        }
    }

    fn close_volume(&mut self, cx: &mut App) {
        if let Some(handle) = self.volume.take() {
            let _ = handle.update(cx, |view, window, _| view.remove(window));
            volume_osd::detach();
        }
    }

    fn close(&mut self, cx: &mut App) {
        volume_popup::remove(cx);
        self.close_volume(cx);
        self.close_mic(cx);
    }

    // No windows means the device can go too. Otherwise only schedule a
    // timer when at least one window has started its idle grace period.
    fn retire_hidden(&mut self, cx: &mut App, now: Instant) -> Wait {
        if self
            .mic_idle
            .expired(self.mic.is_some() && !native_overlay::wants_window(), now)
        {
            self.close_mic(cx);
        }
        if self
            .volume_idle
            .expired(self.volume.is_some() && !volume_osd::card_shown(), now)
        {
            self.close_volume(cx);
        }
        if self.popup_idle.expired(
            volume_popup::popup_hwnd().is_some() && !crate::volume_popup::volume_popup_open(),
            now,
        ) {
            volume_popup::remove(cx);
        }
        if self.mic.is_none() && self.volume.is_none() && volume_popup::popup_hwnd().is_none() {
            return Wait::Retire;
        }
        Wait::ForCommand(
            [self.mic_idle.0, self.volume_idle.0, self.popup_idle.0]
                .into_iter()
                .flatten()
                .min(),
        )
    }
}

#[derive(Default)]
struct Idle(Option<Instant>);

impl Idle {
    fn expired(&mut self, hidden: bool, now: Instant) -> bool {
        if !hidden {
            self.0 = None;
            return false;
        }
        if now >= *self.0.get_or_insert(now + IDLE_TIMEOUT) {
            self.0 = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume_osd::{VolumeOsdContent, VolumeOsdStyle};

    #[test]
    fn unrelated_updates_do_not_extend_the_grace_period() {
        let mut idle = Idle::default();
        let now = Instant::now();
        assert!(!idle.expired(true, now));
        assert!(!idle.expired(true, now + IDLE_TIMEOUT / 2));
        assert!(idle.expired(true, now + IDLE_TIMEOUT));
        assert!(idle.0.is_none());
    }

    #[test]
    fn showing_one_window_cancels_only_its_timer() {
        let (mut mic, mut volume) = (Idle::default(), Idle::default());
        let now = Instant::now();
        assert!(!mic.expired(true, now));
        assert!(!volume.expired(true, now));
        assert!(!mic.expired(false, now + IDLE_TIMEOUT));
        assert!(volume.expired(true, now + IDLE_TIMEOUT));
        assert!(!mic.expired(true, now + IDLE_TIMEOUT));
        assert!(mic.expired(true, now + IDLE_TIMEOUT * 2));
    }

    #[test]
    fn passive_events_do_not_start_directx() {
        for event in [
            VolumeCommand::Style { style: VolumeOsdStyle::default(), music_duration_ms: None },
            VolumeCommand::Media,
            VolumeCommand::Hide,
            VolumeCommand::Positioning(false),
            VolumeCommand::SurfaceReady,
            VolumeCommand::Popup(crate::volume_popup::PopupCommand::Close(1)),
        ] {
            assert!(!Command::Volume(Box::new(event)).needs_renderer());
        }
        assert!(!Command::CheckIdle.needs_renderer());
        assert!(!Command::SurfaceReady.needs_renderer());
        assert!(Command::Volume(Box::new(VolumeCommand::Positioning(true))).needs_renderer());
    }

    #[test]
    fn adapter_preference_is_per_burst() {
        let show = |scale, muted| {
            Command::Volume(Box::new(VolumeCommand::Show {
                style: VolumeOsdStyle {
                    scale,
                    while_muted: true,
                    ..Default::default()
                },
                content: VolumeOsdContent::Level { percent: 20, muted },
            }))
        };
        assert!(show(1.0, false).needs_renderer());
        assert!(show(1.0, false).prefer_warp());
        let mixer = VolumeCommand::Popup(crate::volume_popup::PopupCommand::Close(1));
        assert!(!Command::Volume(Box::new(mixer)).prefer_warp());
        assert!(!show(1.0, true).prefer_warp());
        assert!(!show(2.0, false).prefer_warp());
    }
}
