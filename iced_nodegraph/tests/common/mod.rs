//! Shared harnesses for the test binaries: [`record`] is a fake renderer for
//! assertions on the arguments a widget hands its renderer, while [`shared`]
//! below is the headless GPU renderer the pixel oracles rasterize with.
//!
//! Each `tests/*.rs` file is its OWN test binary, so this module is compiled
//! once PER binary: every binary gets its own `shared()` renderer and thus an
//! isolated `SdfPipeline`. That isolation is deliberate - the pipeline carries
//! frame-surviving state (the shape cache, the static-background texture cache,
//! GPU buffers) ACROSS renders, so two different scenes sharing one pipeline can
//! corrupt each other's render. Keeping each scene's tests in their own binary
//! sidesteps that without touching production code; within a binary every test
//! renders the SAME scene, so the shared pipeline stays consistent.

#![allow(dead_code)]

pub mod record;

use std::sync::{Mutex, MutexGuard, OnceLock};

use iced_wgpu::core::renderer;
use iced_wgpu::core::shell::{Bus, Waker};
use iced_wgpu::core::widget::Tree;
use iced_wgpu::core::window;
use iced_wgpu::core::Widget;
use iced_wgpu::core::Shell;
// Two different `Shell`s: the widget one above, which carries messages out of
// an update, and the graphics one here, which is the window surface a renderer
// draws to.
use iced_wgpu::graphics::Shell as GraphicsShell;
use iced_wgpu::graphics::Viewport;
use iced_wgpu::wgpu;
use iced_wgpu::{Engine, Renderer};

/// One shared headless renderer for the whole binary, behind a mutex.
///
/// A real app owns ONE wgpu device. Every additional device makes the SDF
/// substrate rebuild its shared shader module, layouts and pipelines, and many
/// concurrent devices can deadlock some drivers. Sharing one device and
/// serializing the GPU-touching tests behind this mutex avoids both.
/// `None` => no GPU adapter, so callers skip rather than fail.
pub fn shared() -> Option<MutexGuard<'static, Renderer>> {
    static SHARED: OnceLock<Option<Mutex<Renderer>>> = OnceLock::new();
    SHARED
        .get_or_init(|| headless_renderer().map(Mutex::new))
        .as_ref()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A headless `iced_wgpu::Renderer`, or `None` when no GPU adapter is available
/// (so the suite skips instead of failing on a GPU-less CI box).
fn headless_renderer() -> Option<Renderer> {
    // wgpu 29 takes the descriptor by value and dropped its `Default` — it
    // carries an optional boxed display handle, which a headless instance has
    // no use for.
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("widget_pixel_oracle"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits {
            max_bind_groups: 2,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }))
    .ok()?;
    // No MSAA: the SDF path is analytically antialiased and we want byte-stable
    // output for determinism checks (no multisample resolve variance).
    let engine = Engine::new(
        &adapter,
        device,
        queue,
        wgpu::TextureFormat::Rgba8Unorm,
        None,
        GraphicsShell::headless(),
    );
    // The font and text size moved into `renderer::Settings`, which also
    // carries metrics hinting. The defaults are what a real app gets.
    Some(Renderer::new(engine, renderer::Settings::default()))
}

/// The buffer a test's [`Shell`] publishes into.
///
/// Master publishes to a `Bus` rather than a `&mut Vec`. A bus cannot be
/// indexed, has no `last`, and is not `Debug` — all of which the assertions
/// use — so a test that reads what was published collects it first:
///
/// ```ignore
/// let mut msgs = common::bus::<Msg>();
/// let mut shell = common::shell(&mut msgs);
/// graph.update(/* ... */);
///
/// // The shell's borrow of the bus ends at its last use, so the bus can be
/// // taken from here on.
/// let msgs: Vec<Msg> = msgs.into_iter().collect();
/// ```
pub fn bus<Message>() -> Bus<Message> {
    Bus::new()
}

/// A [`Shell`] publishing into `bus`.
///
/// It also carries the window, a waker, and the clipboard that every widget
/// used to take as a separate `&mut dyn Clipboard` argument. A test has
/// neither a window nor a runtime to wake, so both are stand-ins:
/// `window::Headless` reports no handle, and the waker does nothing.
pub fn shell<Message>(bus: &mut Bus<Message>) -> Shell<'_, Message> {
    static HEADLESS: window::Headless = window::Headless;

    Shell::new(&HEADLESS, Waker::new(|| {}), bus)
}

/// A viewport of `size` physical pixels at a DPI `scale`.
///
/// Master's `Viewport` takes a `renderer::Scale` rather than one number: it
/// keeps the window's DPI factor apart from the application's own zoom. Only
/// the window half is a DPI factor, which is what these tests vary.
pub fn viewport(size: iced_wgpu::core::Size<u32>, scale: f32) -> Viewport {
    Viewport::with_physical_size(
        size,
        renderer::Scale {
            window: scale,
            application: 1.0,
        },
    )
}

/// A widget tree grown the way the runtime grows one.
///
/// On master `Tree::new` builds the root and nothing else — the widget's own
/// `diff` is what fills in the children. A tree that was only `new`ed has no
/// node or pin subtrees, so no pin resolves and nothing inside a node draws.
pub fn tree<Message, Theme, R>(widget: &mut impl Widget<Message, Theme, R>) -> Tree
where
    R: iced_wgpu::core::Renderer,
{
    let mut tree = Tree::new(&*widget);
    tree.diff(widget);
    tree
}
