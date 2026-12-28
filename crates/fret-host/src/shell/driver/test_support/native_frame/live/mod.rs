use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};

#[cfg(feature = "backend-wgpu")]
use self::admission::unacquired_gpu_redraw_skips_admission_until_texture_is_ready;
use self::admission::{
    ending_touch_retires_after_intercept_rebinds_its_device,
    inactive_pane_applies_window_environment_before_pointer_and_wheel_layout,
    same_window_modal_revokes_engine_pointer_lock,
};
#[cfg(target_os = "windows")]
use self::dock::decorated_window_dock_bounds_start_inside_the_outer_frame;
use self::dock::{
    dock_tab_activation_routes_keys_to_the_last_presented_pane,
    docked_middle_drag_keeps_its_pane_through_an_interleaved_primary_click,
    dropped_dock_frame_keeps_pointer_and_accessibility_routes,
};
use self::modal::{
    PopupFocusScenario, failed_publish_releases_captured_touch_and_blurs_the_inactive_pane,
    modal_and_failed_publication_cancel_original_key_release,
    modal_sibling_retires_captured_touch_before_deferred_blur,
    nested_native_modal_owns_the_window_family, semantic_flush_modal_retires_ime_in_the_same_wait,
    window_modal_cancels_background_key_chord,
};
use self::pointer::{
    confined_scrub_delivers_only_the_captured_mouse_motion,
    raw_release_split_by_redraw_preserves_window_release_and_cancels_when_lost,
};
use super::super::super::Driver;
#[cfg(feature = "backend-wgpu")]
use super::accessibility::idle_flush_semantics_command_never_acquires_or_submits;
use crate::session::HostEventProxy;

mod admission;
mod dock;
mod helpers;
#[cfg(any(
    target_os = "macos",
    all(target_os = "windows", feature = "native-ime-replay")
))]
mod ime_chaos_replay;
mod modal;
mod pointer;

// A winit process permits only one event loop. Run the scenarios in separate sessions.
#[cfg_attr(any(target_os = "linux", target_os = "windows"), test)]
#[cfg_attr(
    any(target_os = "linux", target_os = "windows"),
    ignore = "requires a native desktop session"
)]
fn native_window_driver_regressions() {
    struct Suite {
        proxy: Option<HostEventProxy>,
        focus: Option<PopupFocusScenario>,
    }

    impl ApplicationHandler for Suite {
        fn can_create_surfaces(&mut self, events: &dyn ActiveEventLoop) {
            let Some(proxy) = self.proxy.take() else {
                return;
            };
            #[cfg(feature = "backend-wgpu")]
            unacquired_gpu_redraw_skips_admission_until_texture_is_ready(events, &proxy);
            #[cfg(all(feature = "backend-wgpu", feature = "external-driver"))]
            admission::external_driver_captures_occluded_and_minimized_windows(events, &proxy);
            #[cfg(any(
                target_os = "macos",
                all(target_os = "windows", feature = "native-ime-replay")
            ))]
            ime_chaos_replay::native_edit_fences(events, &proxy);
            same_window_modal_revokes_engine_pointer_lock(events, &proxy);
            ending_touch_retires_after_intercept_rebinds_its_device(events, &proxy);
            inactive_pane_applies_window_environment_before_pointer_and_wheel_layout(
                events, &proxy,
            );
            #[cfg(target_os = "windows")]
            decorated_window_dock_bounds_start_inside_the_outer_frame(events);
            #[cfg(feature = "backend-wgpu")]
            idle_flush_semantics_command_never_acquires_or_submits(events, &proxy);
            confined_scrub_delivers_only_the_captured_mouse_motion(events, &proxy);
            dropped_dock_frame_keeps_pointer_and_accessibility_routes(events, &proxy);
            dock::window_chrome_routes_input(events, &proxy);
            dock_tab_activation_routes_keys_to_the_last_presented_pane(events, &proxy);
            docked_middle_drag_keeps_its_pane_through_an_interleaved_primary_click(events, &proxy);
            modal_sibling_retires_captured_touch_before_deferred_blur(events, &proxy);
            modal_and_failed_publication_cancel_original_key_release(events, &proxy);
            failed_publish_releases_captured_touch_and_blurs_the_inactive_pane(events, &proxy);
            semantic_flush_modal_retires_ime_in_the_same_wait(events, &proxy);
            Driver::<()>::native_dock_escape(events, &proxy);
            Driver::<()>::native_drag_across_panes(events, &proxy);
            Driver::<()>::native_close_approval(events, &proxy);
            Driver::<()>::native_modal_blocks_background_close(events, &proxy);
            nested_native_modal_owns_the_window_family(events, &proxy);
            Driver::<()>::native_undocked_close_ownership(events, &proxy);
            Driver::<()>::native_h2_exit_and_retirement(events, &proxy);
            Driver::<()>::native_h2_modal_transfer_and_background_restore(events, &proxy);
            Driver::<()>::native_h2_cleanup_close_plans(events, &proxy);
            Driver::<()>::destroyed_secondary_window_cleans_up_hidden_tabs(events, &proxy);
            Driver::<()>::native_h2_cleanup_reentrant_closes(events, &proxy);
            window_modal_cancels_background_key_chord(events, &proxy);
            Driver::<()>::native_h1_dock_input(events, &proxy);
            Driver::<()>::native_dock_ime(events, &proxy);
            Driver::<()>::native_delete_surrounding_publishes_pending_changes(events, &proxy);
            Driver::<()>::native_input_cleanup_fence(events, &proxy);
            Driver::<()>::native_interleaved_pointer_lock_releases(events, &proxy);
            Driver::<()>::native_popup_retry(events, &proxy);
            raw_release_split_by_redraw_preserves_window_release_and_cancels_when_lost(
                events, &proxy,
            );
            self.focus = Some(PopupFocusScenario::start(events, &proxy));
        }

        fn window_event(
            &mut self,
            events: &dyn ActiveEventLoop,
            native: winit::window::WindowId,
            event: WindowEvent,
        ) {
            if let Some(focus) = &mut self.focus {
                focus.window_event(events, native, event);
            }
        }

        fn about_to_wait(&mut self, events: &dyn ActiveEventLoop) {
            if let Some(focus) = &mut self.focus
                && focus.advance(events)
            {
                self.focus = None;
                events.exit();
            }
        }
    }

    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_any_thread(true).with_x11();
    }
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    let mut events = builder.build().unwrap();
    let (proxy, _receiver) = HostEventProxy::channel(events.create_proxy());
    let mut suite = Suite {
        proxy: Some(proxy),
        focus: None,
    };
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut suite)
        .unwrap();
    assert!(suite.proxy.is_none() && suite.focus.is_none());
}

// Compile the scenarios on macOS too. AppKit requires an event loop on the process main thread.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const _: fn() = native_window_driver_regressions;

// The abort-mode test harness executes each test on a fresh process main thread,
// which is required by AppKit. The default unwind harness uses worker threads.
#[cfg(all(target_os = "macos", panic = "abort", feature = "native-ime-replay"))]
#[test]
#[ignore = "requires a native desktop session and the main-thread test harness"]
fn appkit_native_window_driver_regressions() {
    native_window_driver_regressions();
}
