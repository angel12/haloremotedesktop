//! The remote screen of an RDP, VNC or Screen Sharing tab: a shader widget
//! that copies the session framebuffer's damaged rects into a BGRA texture of
//! the same size, draws it fitted to the widget, and turns keyboard and mouse
//! input into session [`InputEvent`]s.

mod keys;

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use halo_ffi::{InputEvent, MouseButton};
use halo_framebuffer::{Framebuffer, MAX_DAMAGE};
use iced::futures::Stream;
use iced::widget::shader::{self, Viewport};
use iced::{keyboard, mouse, wgpu, window, Event, Point, Rectangle, Size};

/// Points one wheel notch scrolls.
const LINE: f32 = 40.0;

/// What the user did on the screen.
#[derive(Debug, Clone)]
pub enum Action {
    /// Input for the remote computer.
    Input(InputEvent),
    /// A click that gave the screen keyboard focus (the input goes too).
    Focus(InputEvent),
    /// The screen or the window lost focus: release any keys still held.
    Blur,
    /// The widget's size in logical pixels changed.
    Resize(Size),
}

/// The remote computer's pointer, which the screen draws over the picture in
/// place of the local one. Empty `rgba` means the remote pointer is hidden.
#[derive(Debug)]
pub struct RemoteCursor {
    /// Tells images apart, so a new one is uploaded once.
    pub serial: u64,
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// Straight (not premultiplied) RGBA8, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl RemoteCursor {
    fn visible(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.rgba.len() >= self.width as usize * self.height as usize * 4
    }
}

/// Wakes the UI when a screen's framebuffer has a new frame, so a screen is
/// redrawn only when something changed.
#[derive(Clone)]
pub struct FrameWatch {
    pub key: u64,
    pub fb: Arc<Framebuffer>,
}

impl Hash for FrameWatch {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

/// Yields `watch.key` whenever new damage lands, at most about 120 times a
/// second. A thread waits on the framebuffer; it ends within a quarter of a
/// second of the subscription going away.
pub fn frames(watch: &FrameWatch) -> impl Stream<Item = u64> + use<> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    let (fb, key) = (watch.fb.clone(), watch.key);
    std::thread::Builder::new()
        .name("halo-frames".into())
        .spawn(move || {
            while !tx.is_closed() {
                if fb.wait_for_damage(Duration::from_millis(250)) {
                    // Full: a redraw is already on its way, and it takes this damage too.
                    if tx.try_send(key).is_err_and(|e| e.is_disconnected()) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
        })
        .expect("couldn't start the frame watcher");
    rx
}

/// Where a `width`×`height` picture goes in `bounds`: as large as fits, centered.
fn fit(bounds: Rectangle, width: u32, height: u32) -> Rectangle {
    if width == 0 || height == 0 {
        return bounds;
    }
    let scale = (bounds.width / width as f32).min(bounds.height / height as f32);
    let size = Size::new(width as f32 * scale, height as f32 * scale);
    Rectangle::new(
        Point::new(
            bounds.x + (bounds.width - size.width) / 2.0,
            bounds.y + (bounds.height - size.height) / 2.0,
        ),
        size,
    )
}

/// The framebuffer pixel under `position`, if it's on the picture.
fn pixel_at(picture: Rectangle, fb: (u32, u32), position: Point) -> Option<(u32, u32)> {
    if !picture.contains(position) || fb.0 == 0 || fb.1 == 0 {
        return None;
    }
    let x = (position.x - picture.x) / picture.width * fb.0 as f32;
    let y = (position.y - picture.y) / picture.height * fb.1 as f32;
    Some(((x as u32).min(fb.0 - 1), (y as u32).min(fb.1 - 1)))
}

fn button(b: mouse::Button) -> Option<MouseButton> {
    Some(match b {
        mouse::Button::Left => MouseButton::Left,
        mouse::Button::Right => MouseButton::Right,
        mouse::Button::Middle => MouseButton::Middle,
        mouse::Button::Back => MouseButton::Back,
        mouse::Button::Forward => MouseButton::Forward,
        mouse::Button::Other(_) => return None,
    })
}

/// The screen of one session; `id` keys its texture.
pub struct Screen<Message> {
    id: u64,
    fb: Arc<Framebuffer>,
    /// The remote pointer, when the session draws its own.
    cursor: Option<Arc<RemoteCursor>>,
    /// Actual size: the window's scale factor, to draw one remote pixel per
    /// screen pixel. `None` fits the picture to the widget.
    actual: Option<f32>,
    on_action: fn(Action) -> Message,
}

impl<Message> Screen<Message> {
    pub fn new(
        id: u64,
        fb: Arc<Framebuffer>,
        cursor: Option<Arc<RemoteCursor>>,
        actual: Option<f32>,
        on_action: fn(Action) -> Message,
    ) -> Self {
        Self {
            id,
            fb,
            cursor,
            actual,
            on_action,
        }
    }

    /// Where the picture goes in `bounds`.
    fn place(&self, bounds: Rectangle) -> Rectangle {
        let (width, height) = self.fb.size();
        place(bounds, width, height, self.actual)
    }
}

/// Fitted, or at actual size (one remote pixel per screen pixel at `scale`)
/// and centered when that fits. A bigger picture is fitted: there's no panning.
fn place(bounds: Rectangle, width: u32, height: u32, actual: Option<f32>) -> Rectangle {
    if let Some(scale) = actual.filter(|s| *s > 0.0) {
        let size = Size::new(width as f32 / scale, height as f32 / scale);
        if size.width <= bounds.width && size.height <= bounds.height {
            return Rectangle::new(
                Point::new(
                    bounds.x + (bounds.width - size.width) / 2.0,
                    bounds.y + (bounds.height - size.height) / 2.0,
                ),
                size,
            );
        }
    }
    fit(bounds, width, height)
}

#[derive(Default)]
pub struct State {
    focused: bool,
    size: Option<Size>,
    /// Buttons pressed on the picture, so their releases go to the remote even
    /// when the pointer has left it.
    held: u8,
}

fn bit(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 4,
        MouseButton::Back => 8,
        MouseButton::Forward => 16,
    }
}

impl<Message> shader::Program<Message> for Screen<Message> {
    type State = State;
    type Primitive = Primitive;

    fn update(
        &self,
        state: &mut State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<shader::Action<Message>> {
        let send = |a: Action| Some(shader::Action::publish((self.on_action)(a)));
        let picture = self.place(bounds);
        let fb = self.fb.size();
        match event {
            // New frames come through `frames`; a redraw only checks the size.
            Event::Window(window::Event::RedrawRequested(_)) => {
                if state.size != Some(bounds.size()) {
                    state.size = Some(bounds.size());
                    return send(Action::Resize(bounds.size()));
                }
                None
            }
            // The window lost keyboard focus (another app, or a compositor
            // moving focus between seats): nothing can be released there, so
            // release held keys now, but the screen stays the focused widget.
            Event::Window(window::Event::Unfocused) if state.focused => send(Action::Blur),
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let position = cursor.position()?;
                let (x, y) = if state.held != 0 {
                    // Dragging: clamp to the picture's edge.
                    let clamped = Point::new(
                        position
                            .x
                            .clamp(picture.x, picture.x + picture.width - 0.01),
                        position
                            .y
                            .clamp(picture.y, picture.y + picture.height - 0.01),
                    );
                    pixel_at(picture, fb, clamped)?
                } else {
                    pixel_at(picture, fb, position)?
                };
                send(Action::Input(InputEvent::PointerMove { x, y }))
            }
            Event::Mouse(mouse::Event::ButtonPressed(b)) => {
                let on_picture = cursor
                    .position()
                    .and_then(|p| pixel_at(picture, fb, p))
                    .is_some();
                if !on_picture {
                    if state.focused && !cursor.is_over(bounds) {
                        state.focused = false;
                        state.held = 0;
                        return send(Action::Blur);
                    }
                    return None;
                }
                let b = button(*b)?;
                state.held |= bit(b);
                let input = InputEvent::Button {
                    button: b,
                    down: true,
                };
                let action = if state.focused {
                    Action::Input(input)
                } else {
                    state.focused = true;
                    Action::Focus(input)
                };
                send(action).map(shader::Action::and_capture)
            }
            Event::Mouse(mouse::Event::ButtonReleased(b)) => {
                let b = button(*b)?;
                if state.held & bit(b) == 0 {
                    return None;
                }
                state.held &= !bit(b);
                send(Action::Input(InputEvent::Button {
                    button: b,
                    down: false,
                }))
                .map(shader::Action::and_capture)
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(picture) => {
                // iced's positive y is away from the user; the session's is down.
                let (dx, dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (-x * LINE, -y * LINE),
                    mouse::ScrollDelta::Pixels { x, y } => (-x, -y),
                };
                send(Action::Input(InputEvent::Scroll { dx, dy })).map(shader::Action::and_capture)
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                physical_key,
                key,
                modifiers,
                ..
            }) if state.focused && crate::shortcuts::shortcut(key, *modifiers).is_none() => {
                let usage = keys::usage(physical_key)?;
                send(Action::Input(InputEvent::Key { usage, down: true }))
                    .map(shader::Action::and_capture)
            }
            Event::Keyboard(keyboard::Event::KeyReleased {
                physical_key,
                key,
                modifiers,
                ..
            }) if state.focused && crate::shortcuts::shortcut(key, *modifiers).is_none() => {
                let usage = keys::usage(physical_key)?;
                send(Action::Input(InputEvent::Key { usage, down: false }))
                    .map(shader::Action::and_capture)
            }
            _ => None,
        }
    }

    fn draw(&self, _state: &State, cursor: mouse::Cursor, bounds: Rectangle) -> Primitive {
        let (width, _) = self.fb.size();
        let picture = self.place(bounds);
        // The remote pointer goes where the local one is, at the picture's scale.
        let pointer = self
            .cursor
            .as_ref()
            .filter(|c| c.visible() && width > 0)
            .zip(cursor.position().filter(|p| picture.contains(*p)))
            .map(|(image, at)| {
                let scale = picture.width / width as f32;
                let left = at.x - image.hotspot_x as f32 * scale;
                let top = at.y - image.hotspot_y as f32 * scale;
                let (w, h) = (image.width as f32 * scale, image.height as f32 * scale);
                Pointer {
                    image: image.clone(),
                    rect: [
                        (left - picture.x) / picture.width,
                        (top - picture.y) / picture.height,
                        (left + w - picture.x) / picture.width,
                        (top + h - picture.y) / picture.height,
                    ],
                }
            });
        Primitive {
            id: self.id,
            fb: self.fb.clone(),
            picture,
            pointer,
        }
    }

    fn mouse_interaction(
        &self,
        _state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        // The remote pointer stands in for the local one (or is hidden on purpose).
        if self.cursor.is_some() && cursor.is_over(self.place(bounds)) {
            mouse::Interaction::Hidden
        } else {
            mouse::Interaction::None
        }
    }
}

/// The remote pointer and where it goes, as fractions of the picture:
/// left, top, right, bottom.
struct Pointer {
    image: Arc<RemoteCursor>,
    rect: [f32; 4],
}

/// One frame of one screen, drawn by [`Pipeline`].
pub struct Primitive {
    id: u64,
    fb: Arc<Framebuffer>,
    /// Where the picture goes, in logical pixels.
    picture: Rectangle,
    pointer: Option<Pointer>,
}

impl fmt::Debug for Primitive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Primitive")
            .field("id", &self.id)
            .field("picture", &self.picture)
            .finish_non_exhaustive()
    }
}

/// One screen's texture.
struct Gpu {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
    epoch: u64,
    /// The picture in physical pixels: x, y, width, height.
    viewport: [f32; 4],
    last_used: u64,
    cursor: Option<CursorGpu>,
    /// Whether to draw the cursor this frame.
    show_cursor: bool,
}

/// The remote pointer's texture and where it goes.
struct CursorGpu {
    serial: u64,
    bind_group: wgpu::BindGroup,
    /// Its rect as fractions of the picture (`Pointer::rect`).
    rect: wgpu::Buffer,
}

pub struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    cursor_pipeline: wgpu::RenderPipeline,
    cursor_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    format: wgpu::TextureFormat,
    screens: HashMap<u64, Gpu>,
    frame: u64,
}

const SHADER: &str = r"
struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, 1.0),
    );
    let xy = corners[i];
    var out: Out;
    out.position = vec4<f32>(xy, 0.0, 1.0);
    out.uv = vec2<f32>((xy.x + 1.0) * 0.5, (1.0 - xy.y) * 0.5);
    return out;
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSample(picture, picture_sampler, in.uv).rgb, 1.0);
}
";

/// The pointer: a quad at `rect` (fractions of the picture's viewport),
/// blended over it.
const CURSOR_SHADER: &str = r"
struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;
@group(0) @binding(2) var<uniform> rect: vec4<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0),
    );
    let uv = corners[i];
    let p = mix(rect.xy, rect.zw, uv);
    var out: Out;
    out.position = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    return textureSample(image, image_sampler, in.uv);
}
";

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// A full-viewport triangle-strip pipeline from WGSL `source` (`vs`, `fs`).
fn render_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    source: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("halo screen"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("halo screen"),
        bind_group_layouts: &[layout],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("halo screen"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("halo screen"),
            entries: &[texture_entry(0), sampler_entry(1)],
        });
        let cursor_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("halo screen pointer"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline = render_pipeline(device, &layout, SHADER, format, None);
        let cursor_pipeline = render_pipeline(
            device,
            &cursor_layout,
            CURSOR_SHADER,
            format,
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("halo screen"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        Self {
            pipeline,
            layout,
            cursor_pipeline,
            cursor_layout,
            sampler,
            format,
            screens: HashMap::new(),
            frame: 0,
        }
    }

    /// Frees the textures of screens that haven't been drawn for a while
    /// (closed tabs, or tabs in the background for about ten seconds).
    fn trim(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        self.screens
            .retain(|_, gpu| frame.saturating_sub(gpu.last_used) < 600);
    }
}

impl Pipeline {
    /// The texture's format: sRGB when the window's is, so the remote
    /// computer's colors pass through unchanged either way.
    fn texture_format(&self) -> wgpu::TextureFormat {
        if self.format.is_srgb() {
            wgpu::TextureFormat::Bgra8UnormSrgb
        } else {
            wgpu::TextureFormat::Bgra8Unorm
        }
    }

    /// The pointer image's texture, uploaded once per image.
    fn create_cursor(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &RemoteCursor,
    ) -> CursorGpu {
        let size = wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        };
        let format = if self.format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("halo screen pointer"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image.rgba[..image.width as usize * image.height as usize * 4],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width * 4),
                rows_per_image: None,
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let rect = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("halo screen pointer"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("halo screen pointer"),
            layout: &self.cursor_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: rect.as_entire_binding(),
                },
            ],
        });
        CursorGpu {
            serial: image.serial,
            bind_group,
            rect,
        }
    }

    fn create(&self, device: &wgpu::Device, width: u32, height: u32, epoch: u64) -> Gpu {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("halo screen"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.texture_format(),
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("halo screen"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        Gpu {
            texture,
            bind_group,
            size: (width, height),
            epoch,
            viewport: [0.0; 4],
            last_used: 0,
            cursor: None,
            show_cursor: false,
        }
    }
}

/// Copies one rect of `pixels` (rows `stride` bytes apart) into the texture.
fn upload(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    pixels: &[u8],
    stride: usize,
    rect: halo_framebuffer::Rect,
) {
    let rect = rect.clipped(texture.width(), texture.height());
    if rect.is_empty() {
        return;
    }
    let start = rect.y as usize * stride + rect.x as usize * 4;
    let end = (rect.y + rect.h - 1) as usize * stride + (rect.x + rect.w) as usize * 4;
    let Some(bytes) = pixels.get(start..end) else {
        return;
    };
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: rect.x,
                y: rect.y,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: rect.w,
            height: rect.h,
            depth_or_array_layers: 1,
        },
    );
}

impl shader::Primitive for Primitive {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let frame = pipeline.frame;
        // Made before the read borrows `pipeline.screens`.
        let new_cursor = self.pointer.as_ref().and_then(|p| {
            let current = pipeline
                .screens
                .get(&self.id)
                .and_then(|gpu| gpu.cursor.as_ref())
                .map(|c| c.serial);
            (current != Some(p.image.serial))
                .then(|| pipeline.create_cursor(device, queue, &p.image))
        });
        self.fb.read(MAX_DAMAGE, |f| {
            let stale = pipeline
                .screens
                .get(&self.id)
                .is_none_or(|gpu| gpu.epoch != f.epoch || gpu.size != (f.width, f.height));
            if stale {
                let gpu = pipeline.create(device, f.width, f.height, f.epoch);
                pipeline.screens.insert(self.id, gpu);
            }
            let Some(gpu) = pipeline.screens.get_mut(&self.id) else {
                return;
            };
            if stale {
                let whole = halo_framebuffer::Rect::new(0, 0, f.width, f.height);
                upload(queue, &gpu.texture, f.pixels, f.stride, whole);
            } else {
                for rect in &f.damage {
                    upload(queue, &gpu.texture, f.pixels, f.stride, *rect);
                }
            }
            let scale = viewport.scale_factor();
            gpu.viewport = [
                (self.picture.x * scale).round(),
                (self.picture.y * scale).round(),
                (self.picture.width * scale).round().max(1.0),
                (self.picture.height * scale).round().max(1.0),
            ];
            gpu.last_used = frame;
            if new_cursor.is_some() {
                gpu.cursor = new_cursor;
            }
            gpu.show_cursor = false;
            if let (Some(pointer), Some(cursor)) = (&self.pointer, &gpu.cursor) {
                let bytes: Vec<u8> = pointer.rect.iter().flat_map(|v| v.to_ne_bytes()).collect();
                queue.write_buffer(&cursor.rect, 0, &bytes);
                gpu.show_cursor = true;
            }
        });
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(gpu) = pipeline.screens.get(&self.id) else {
            return true;
        };
        let [x, y, w, h] = gpu.viewport;
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, &gpu.bind_group, &[]);
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.draw(0..4, 0..1);
        if let (true, Some(cursor)) = (gpu.show_cursor, &gpu.cursor) {
            pass.set_pipeline(&pipeline.cursor_pipeline);
            pass.set_bind_group(0, &cursor.bind_group, &[]);
            pass.draw(0..4, 0..1);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fits_inside_and_centers() {
        let bounds = Rectangle::new(Point::new(10.0, 20.0), Size::new(400.0, 300.0));
        // Same aspect: fills.
        assert_eq!(fit(bounds, 800, 600), bounds);
        // Wider: full width, centered vertically.
        let wide = fit(bounds, 800, 300);
        assert_eq!(wide.width, 400.0);
        assert_eq!(wide.height, 150.0);
        assert_eq!(wide.y, 20.0 + 75.0);
    }

    #[test]
    fn actual_size_is_centered_when_it_fits_and_fitted_when_it_doesnt() {
        let bounds = Rectangle::new(Point::new(0.0, 0.0), Size::new(400.0, 300.0));
        let small = place(bounds, 400, 200, Some(2.0));
        assert_eq!((small.width, small.height), (200.0, 100.0));
        assert_eq!((small.x, small.y), (100.0, 100.0));
        assert_eq!(
            place(bounds, 2000, 2000, Some(2.0)),
            fit(bounds, 2000, 2000)
        );
        assert_eq!(place(bounds, 800, 600, None), bounds);
    }

    #[test]
    fn positions_map_to_framebuffer_pixels() {
        let picture = Rectangle::new(Point::new(0.0, 0.0), Size::new(400.0, 300.0));
        assert_eq!(
            pixel_at(picture, (800, 600), Point::new(0.0, 0.0)),
            Some((0, 0))
        );
        assert_eq!(
            pixel_at(picture, (800, 600), Point::new(200.0, 150.0)),
            Some((400, 300))
        );
        assert_eq!(
            pixel_at(picture, (800, 600), Point::new(399.99, 299.99)),
            Some((799, 599))
        );
        assert_eq!(pixel_at(picture, (800, 600), Point::new(401.0, 10.0)), None);
    }
}
