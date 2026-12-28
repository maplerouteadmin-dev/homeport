//! Pictures of Homeport's screens without a window (tests, run by hand):
//! egui drawn into a texture. Screens and sizes to look at after a change to
//! the look; also what the idle window asks to be drawn again.

use eframe::{egui, egui_wgpu, wgpu};

pub struct Stage {
    /// None: frames are only laid out, never drawn (tests without a GPU).
    gpu: Option<Gpu>,
    pub ctx: egui::Context,
    pub time: f64,
    /// Pixels, and pixels a point.
    size: (u32, u32),
    scale: f32,
    /// What the last frame showed (with accesskit on): each labelled
    /// widget's words, place, and whether it can be used.
    pub nodes: Vec<(String, egui::Rect, bool)>,
    /// The widget with the keyboard (and controller) focus: its words and place.
    pub focus: Option<(String, egui::Rect)>,
    /// Every widget that can take the focus (buttons, boxes, fields, links):
    /// its words and place, from the last frame.
    pub focusable: Vec<(String, egui::Rect)>,
    /// The words of every text drawn in the last frame.
    pub texts: Vec<String>,
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Stage {
    pub fn new(size: (u32, u32), scale: f32) -> Stage {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU");
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("a device");
        let renderer = egui_wgpu::Renderer::new(&device, FORMAT, Default::default());
        Stage { gpu: Some(Gpu { device, queue, renderer }), ..Stage::without_gpu(size, scale) }
    }

    /// Laid out and read, never drawn: no pictures.
    pub fn without_gpu(size: (u32, u32), scale: f32) -> Stage {
        Stage { gpu: None, ctx: egui::Context::default(), time: 0.0, size, scale, nodes: Vec::new(), focus: None, focusable: Vec::new(), texts: Vec::new() }
    }

    /// A different window size from the next frame on.
    pub fn set_size(&mut self, size: (u32, u32)) {
        self.size = size;
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Where the usable widget labelled `label` is (the one nearest `near`
    /// when there are several), from the last frame.
    pub fn find(&self, label: &str, near: Option<f32>) -> Option<egui::Rect> {
        let mut found: Vec<egui::Rect> = self.nodes.iter().filter(|(l, _, on)| l == label && *on).map(|(_, r, _)| *r).collect();
        if let Some(y) = near {
            found.sort_by(|a, b| (a.center().y - y).abs().total_cmp(&(b.center().y - y).abs()));
        }
        found.first().copied()
    }

    /// A mouse click there, as the events of two frames.
    pub fn click_events(at: egui::Pos2) -> [Vec<egui::Event>; 2] {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        [vec![egui::Event::PointerMoved(at), button(true)], vec![button(false)]]
    }

    /// One frame: how long until the next one it asked for, and its pixels
    /// when `keep`.
    pub fn frame(&mut self, events: Vec<egui::Event>, keep: bool, ui: &mut dyn FnMut(&egui::Context)) -> (std::time::Duration, Option<image::RgbaImage>) {
        self.time += 1.0 / 60.0;
        let (w, h) = self.size;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32) / self.scale / self.ctx.zoom_factor())),
            time: Some(self.time),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            max_texture_side: Some(8192),
            events,
            ..Default::default()
        };
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(self.scale);
        let out = self.ctx.run(input, |ctx| ui(ctx));
        if let Some(tree) = &out.platform_output.accesskit_update {
            self.nodes = tree
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let label = n.label().or(n.value())?.to_owned();
                    let b = n.bounds()?;
                    let r = egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32));
                    Some((label, r, !n.is_disabled()))
                })
                .collect();
            let words = |n: &eframe::egui::accesskit::Node| n.label().or(n.value()).unwrap_or_default().to_owned();
            let place = |n: &eframe::egui::accesskit::Node| {
                n.bounds().map(|b| egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32))).unwrap_or(egui::Rect::NOTHING)
            };
            self.focus = tree.nodes.iter().find(|(id, _)| *id == tree.focus).map(|(_, n)| (words(n), place(n)));
            use eframe::egui::accesskit::Role;
            self.focusable = tree
                .nodes
                .iter()
                .filter(|(_, n)| !n.is_disabled() && matches!(n.role(), Role::Button | Role::CheckBox | Role::RadioButton | Role::TextInput | Role::MultilineTextInput | Role::Link | Role::ComboBox | Role::Slider | Role::SpinButton | Role::Tab))
                .map(|(_, n)| (words(n), place(n)))
                .collect();
        }
        fn texts(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        self.texts.clear();
        for c in &out.shapes {
            texts(&c.shape, &mut self.texts);
        }
        let delay = out.viewport_output.values().map(|v| v.repaint_delay).min().unwrap_or(std::time::Duration::MAX);
        let Some(gpu) = &mut self.gpu else { return (delay, None) };
        for (id, d) in &out.textures_delta.set {
            gpu.renderer.update_texture(&gpu.device, &gpu.queue, *id, d);
        }
        let picture = keep.then(|| self.draw(out.shapes, out.pixels_per_point));
        let gpu = self.gpu.as_mut().unwrap();
        for id in &out.textures_delta.free {
            gpu.renderer.free_texture(id);
        }
        (delay, picture)
    }

    fn draw(&mut self, shapes: Vec<egui::epaint::ClippedShape>, ppp: f32) -> image::RgbaImage {
        let (w, h) = self.size;
        let jobs = self.ctx.tessellate(shapes, ppp);
        let Gpu { device, queue, renderer } = self.gpu.as_mut().unwrap();
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [w, h], pixels_per_point: ppp };
        let extent = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        let more = renderer.update_buffers(&device, &queue, &mut enc, &jobs, &screen);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, &jobs, &screen);
        }
        let row = (w * 4).next_multiple_of(256);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
            },
            extent,
        );
        queue.submit(more.into_iter().chain([enc.finish()]));
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range();
        let pixels: Vec<u8> = data.chunks(row as usize).flat_map(|r| &r[..w as usize * 4]).copied().collect();
        image::RgbaImage::from_raw(w, h, pixels).unwrap()
    }
}
