use std::time::Instant;
use wgpu::util::DeviceExt;
const A: u32 = 2048;
const HEAD: &str = r#"
struct Globals { screen: vec2<f32>, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var atlas_tex: texture_2d_array<f32>;
@group(0) @binding(2) var atlas_smp: sampler;
struct VsIn { @location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) layer: f32, @location(3) color: vec4<f32> };
struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) @interpolate(flat) layer: i32, @location(2) color: vec4<f32> };
@vertex fn vs(in: VsIn) -> VsOut {
    var out: VsOut;
    out.pos = vec4<f32>(in.pos.x / globals.screen.x * 2.0 - 1.0, 1.0 - in.pos.y / globals.screen.y * 2.0, 0.0, 1.0);
    out.uv = in.uv; out.layer = i32(in.layer + 0.5); out.color = in.color; return out;
}
"#;
const SHADERS: [(&str, &str); 4] = [
    ("sample     ", "@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> { return in.color * textureSample(atlas_tex, atlas_smp, in.uv, in.layer); }"),
    ("sampleLevel", "@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> { return in.color * textureSampleLevel(atlas_tex, atlas_smp, in.uv, in.layer, 0.0); }"),
    ("load       ", "@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> { let at = vec2<i32>(in.uv * vec2<f32>(textureDimensions(atlas_tex))); return in.color * textureLoad(atlas_tex, at, in.layer, 0); }"),
    ("no texture ", "@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> { return in.color + in.uv.x * 0.0; }"),
];
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct V { pos: [f32; 2], uv: [f32; 2], layer: f32, color: [f32; 4] }
fn quad(o: &mut Vec<V>, x: f32, y: f32, w: f32, h: f32, u: f32, uw: f32, c: [f32; 4]) {
    let v = |a: f32, b: f32| V { pos: [x + a * w, y + b * h], uv: [u + a * uw, u + b * uw], layer: 0.0, color: c };
    o.extend([v(0., 0.), v(1., 0.), v(0., 1.), v(1., 0.), v(1., 1.), v(0., 1.)]);
}
fn main() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::DX12 | wgpu::Backends::VULKAN, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { force_fallback_adapter: cfg!(windows), ..Default::default() })).unwrap();
    println!("BENCH {:?} cores={}", adapter.get_info().name, std::thread::available_parallelism().unwrap());
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let f = wgpu::TextureFormat::Bgra8Unorm;
    let tex = |w, h, format, usage| d.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] });
    let atlas = tex(A, A, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    q.write_texture(atlas.as_image_copy(), &vec![200u8; (A * A * 4) as usize], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(A * 4), rows_per_image: None }, atlas.size());
    let av = atlas.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    let smp = d.create_sampler(&Default::default());
    let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
    let e = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: vf, ty, count: None };
    let bgl = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[
        e(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
        e(1, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false }),
        e(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering))] });
    let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    for (w, h) in [(1100u32, 700u32), (1920, 1080)] {
        let glob = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&[w as f32, h as f32, 0.0, 0.0]), usage: wgpu::BufferUsages::UNIFORM });
        let bg = d.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: glob.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&av) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&smp) }] });
        let rt = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let canvas = tex(w, h, f, rt | wgpu::TextureUsages::COPY_SRC);
        let back = tex(w, h, f, rt | wgpu::TextureUsages::COPY_DST);
        let (cw, ch) = (10.0, 21.0);
        let mut empty = Vec::new();
        quad(&mut empty, 0., 0., w as f32, 40., 0.001, 0.0, [0.1, 0.1, 0.1, 1.0]);
        let mut text = empty.clone();
        for r in 0..((h as f32 - 40.) / ch) as u32 { for c in 0..78.min((w as f32 / cw) as u32) {
            quad(&mut text, c as f32 * cw, 40. + r as f32 * ch, 8., 14., 0.1 + (c % 40) as f32 * 0.005, 0.004, [0.9, 0.9, 0.9, 1.0]);
        } }
        let mut back_text = Vec::new();
        quad(&mut back_text, 0., 0., w as f32, h as f32, 0.001, 0.0, [0.0, 0.1, 0.1, 1.0]);
        back_text.extend(&text);
        for (sname, body) in SHADERS {
            let m = d.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(format!("{HEAD}{body}").into()) });
            let p = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor { label: None, layout: Some(&layout),
                vertex: wgpu::VertexState { module: &m, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 36, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32, 3 => Float32x4] })] },
                fragment: Some(wgpu::FragmentState { module: &m, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: f, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })] }),
                primitive: Default::default(), depth_stencil: None, multisample: Default::default(), multiview_mask: None, cache: None });
            for (name, verts) in [("nearly empty  ", &empty), ("text          ", &text), ("text+backdrop ", &back_text)] {
                let mut t = Vec::new();
                for _ in 0..25 {
                    let t0 = Instant::now();
                    let vb = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(verts), usage: wgpu::BufferUsages::VERTEX });
                    let mut enc = d.create_command_encoder(&Default::default());
                    {
                        let view = canvas.create_view(&Default::default());
                        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor { label: None, color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })], depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None, multiview_mask: None });
                        pass.set_pipeline(&p); pass.set_bind_group(0, &bg, &[]); pass.set_vertex_buffer(0, vb.slice(..)); pass.draw(0..verts.len() as u32, 0..1);
                    }
                    enc.copy_texture_to_texture(canvas.as_image_copy(), back.as_image_copy(), canvas.size());
                    q.submit([enc.finish()]);
                    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    t.push(t0.elapsed().as_secs_f64() * 1000.0);
                }
                t.sort_by(f64::total_cmp);
                println!("BENCH {w}x{h} {sname} {name} p50={:.2} max={:.2} ms", t[12], t[24]);
            }
        }
    }
}
