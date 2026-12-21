use eframe::egui::{self, Rect};
#[cfg(any(windows, test))]
use eframe::egui::{Pos2, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    position: Option<[f32; 2]>,
    size: [f32; 2],
    scale: f32,
    pub maximized: bool,
}

impl Placement {
    pub fn capture(
        previous: Option<Self>,
        viewport: &egui::ViewportInfo,
        pixels_per_point: f32,
        viewport_rect: Rect,
    ) -> Option<Self> {
        if viewport.minimized == Some(true) || viewport.fullscreen == Some(true) {
            return previous;
        }
        if viewport.maximized == Some(true) {
            let mut saved = previous.unwrap_or(Self {
                position: None,
                size: [1280.0, 800.0],
                scale: 1.0,
                maximized: true,
            });
            saved.maximized = true;
            return Some(saved);
        }
        // Windows uses physical desktop coordinates across monitors with different DPIs.
        let native = viewport.native_pixels_per_point.unwrap_or(pixels_per_point);
        let zoom = pixels_per_point / native;
        let scale = if cfg!(windows) {
            pixels_per_point
        } else {
            zoom
        };
        // Wayland supplies a surface size but no absolute desktop coordinates.
        let rect = if cfg!(windows) {
            viewport.outer_rect
        } else {
            Some(viewport.inner_rect.unwrap_or(viewport_rect))
        };
        let Some(rect) = rect.filter(Rect::is_positive) else {
            return previous;
        };
        Some(Self {
            position: viewport.outer_rect.map(|r| (r.min * scale).into()),
            size: (rect.size() * zoom).into(),
            scale: native,
            maximized: false,
        })
    }

    #[cfg(target_os = "macos")]
    pub fn window_state(window: &impl raw_window_handle::HasWindowHandle) -> Option<(bool, bool)> {
        let raw_window_handle::RawWindowHandle::AppKit(handle) =
            window.window_handle().ok()?.as_raw()
        else {
            return None;
        };
        // egui-winit only samples these flags at startup on macOS. Query the live
        // NSView on the UI thread outside any egui context locks.
        let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
        let window = view.window()?;
        Some((window.isZoomed(), window.isMiniaturized()))
    }
}

#[cfg(not(windows))]
pub fn configure(options: &mut eframe::NativeOptions, saved: Option<Placement>) {
    options.centered = saved.and_then(|s| s.position).is_none();
    if let Some(saved) = saved {
        let mut viewport = options
            .viewport
            .clone()
            .with_inner_size(saved.size)
            .with_maximized(saved.maximized);
        if let Some(pos) = saved.position {
            viewport = viewport.with_position(pos);
        }
        options.viewport = viewport;
    }
}

#[cfg(any(windows, test))]
fn fit(saved: Option<Placement>, work: Rect, scale: f32) -> Rect {
    let default_size = vec2(1280.0, 800.0).min(work.size() * 0.9 / scale);
    let size = saved.map_or(default_size, |s| Vec2::from(s.size));
    let size = (size.max(vec2(480.0, 320.0)) * scale).min(work.size());
    let pos = saved
        .and_then(|s| s.position)
        .map(Pos2::from)
        .filter(|&p| Rect::from_min_size(p, size).intersects(work))
        .unwrap_or_else(|| work.center() - size * 0.5);
    Rect::from_min_size(pos.clamp(work.min, work.max - size), size)
}

#[cfg(windows)]
pub fn restore(
    window: &impl raw_window_handle::HasWindowHandle,
    saved: Option<Placement>,
) -> Result<(), String> {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromRect},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
        },
    };
    let RawWindowHandle::Win32(handle) =
        window.window_handle().map_err(|e| e.to_string())?.as_raw()
    else {
        return Err("Missing Windows handle".into());
    };
    let [x, y] = saved.and_then(|s| s.position).unwrap_or_default();
    let size = saved.map_or(Vec2::ZERO, |s| Vec2::from(s.size) * s.scale);
    let bounds = RECT {
        left: x as i32,
        top: y as i32,
        right: (x + size.x) as i32,
        bottom: (y + size.y) as i32,
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // Place the hidden window in physical pixels before the first frame. Passing
    // logical coordinates at creation uses the starting monitor's DPI instead.
    unsafe {
        let monitor = MonitorFromRect(&bounds, MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let (mut dx, mut dy) = (0, 0);
        let hr = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        if hr < 0 || dx == 0 {
            return Err(format!("Cannot read monitor DPI ({hr:#x})"));
        }
        let area = info.rcWork;
        let work = Rect::from_min_max(
            pos2(area.left as f32, area.top as f32),
            pos2(area.right as f32, area.bottom as f32),
        );
        let rect = fit(saved, work, dx as f32 / 96.0);
        if SetWindowPos(
            handle.hwnd.get() as _,
            std::ptr::null_mut(),
            rect.left().round() as i32,
            rect.top().round() as i32,
            rect.width().round() as i32,
            rect.height().round() as i32,
            SWP_NOACTIVATE | SWP_NOZORDER,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_first_launch_and_disconnected_monitor_fit_work_area() {
        let work = Rect::from_min_size(Pos2::ZERO, vec2(1366.0, 720.0));
        let initial = fit(None, work, 1.0);
        assert_eq!(initial.center(), work.center());
        assert!(work.contains_rect(initial));
        let saved = Placement {
            position: Some([-1800.0, 50.0]),
            size: [900.0, 600.0],
            scale: 1.5,
            maximized: false,
        };
        let left = Rect::from_min_size(pos2(-1920.0, 0.0), vec2(1920.0, 1080.0));
        assert_eq!(
            fit(Some(saved), left, 1.5),
            Rect::from_min_size(pos2(-1800.0, 50.0), vec2(1350.0, 900.0))
        );
        let restored = fit(Some(saved), work, 1.5);
        assert_eq!(restored.center(), work.center());
        assert!(work.contains_rect(restored));
    }

    #[test]
    fn maximize_and_minimize_keep_the_last_normal_bounds() {
        let bounds = Rect::from_min_size(pos2(20.0, 30.0), vec2(870.0, 570.0));
        let mut viewport = egui::ViewportInfo {
            inner_rect: Some(bounds),
            outer_rect: Some(bounds),
            ..Default::default()
        };
        let normal = Placement::capture(None, &viewport, 1.0, bounds).unwrap();
        viewport.maximized = Some(true);
        viewport.outer_rect = Some(Rect::EVERYTHING);
        let max = Placement::capture(Some(normal), &viewport, 1.0, bounds).unwrap();
        assert_eq!(
            max,
            Placement {
                maximized: true,
                ..normal
            }
        );
        viewport.minimized = Some(true);
        viewport.maximized = Some(false);
        assert_eq!(
            Placement::capture(Some(max), &viewport, 1.0, bounds),
            Some(max)
        );
    }
}
