use crate::runtime::assets::{AssetHandle, AssetStore};
use crate::runtime::rendering::TilemapRenderer;
use crate::runtime::rendering::sprite_rendering::components::sprite;
use crate::runtime::rendering::tilemap_rendering::TilemapInstance;
use crate::runtime::rendering::InstanceLayout;
use crate::runtime::rendering::camera::Camera;
use crate::runtime::rendering::gui_rendering::GuiCharInstance;
use crate::runtime::rendering::gui_rendering::gui_shape_instance::GuiShapeInstance;
use crate::runtime::rendering::sprite_rendering::SpriteInstance;
use crate::runtime::rendering::texture::Texture;
use crate::runtime::rendering::vertex::Vertex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;
use wgpu::util::DeviceExt;
use winit::window::Window;

use super::PipelineKey;
use super::Batch;




pub struct PipelineConfig<'a> {
    pub shader_source: &'a str,
    pub blend: wgpu::BlendState,
    // extend later: depth_stencil, primitive, etc.
}
// Renderer
// pub struct PipelineEntry {
//     pipeline: wgpu::RenderPipeline,
//     // stride used when this pipeline was built — for validation
//     instance_stride: usize,
// }

pub struct Renderer {
    // wgpu core
    instance: wgpu::Instance,
    adapter: Option<wgpu::Adapter>,
    surface: Option<wgpu::Surface<'static>>,
    pub device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    config: Option<wgpu::SurfaceConfiguration>,

    // pipeline
    // Kill this shunt it to the instances
    // bind_group_layout: Option<wgpu::BindGroupLayout>,

    pipelines: HashMap<PipelineKey, wgpu::RenderPipeline>,

    // shared geometry
    vertex_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    num_indices: u32,

    // camera
    pub camera: Camera,
    camera_buffer: Option<wgpu::Buffer>,
    gui_camera_buffer: Option<wgpu::Buffer>,
    // batches
    pub batches: Vec<Batch>,

    // tilemap
    pub tilemaps: Vec<TilemapRenderer>,

    // asset store
    asset_store: Option<Arc<OnceLock<AssetStore>>>,

    // window
    pub size: winit::dpi::PhysicalSize<u32>,

    // MSAA
    msaa_texture: Option<wgpu::TextureView>,
    sample_count: u32,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            gui_camera_buffer: None,
            pipelines: HashMap::default(),
            instance: wgpu::Instance::default(),
            adapter: None,
            surface: None,
            device: None,
            queue: None,
            config: None,
            vertex_buffer: None,
            index_buffer: None,
            num_indices: 0,
            camera: Camera::default(),
            camera_buffer: None,
            asset_store: None,
            tilemaps: Vec::new(),
            batches: Vec::new(),
            size: winit::dpi::PhysicalSize::new(240, 120),
            msaa_texture: None,
            sample_count: 4,
        }
    }

    fn build_pipeline(&self,
        config: &PipelineConfig,
        instance_bgl: wgpu::BindGroupLayout,
        instance_vl: wgpu::VertexBufferLayout
    ) -> wgpu::RenderPipeline {
        let shader = self
            .device()
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(config.shader_source.into()),
            });

        let layout = self
            .device()
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&instance_bgl)],
                immediate_size: 0,
            });

        self.device()
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Vertex::layout(), instance_vl],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.config.as_ref().unwrap().format,
                        blend: Some(config.blend),
                        write_mask: wgpu::ColorWrites::COLOR,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: self.sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
    }
    /// Register a built-in or custom pipeline at any time.
    pub fn register_pipeline<I: InstanceLayout>(
        &mut self,
        key: PipelineKey,
        config: PipelineConfig,
    ) {
        let pipeline = self.build_pipeline(&config, I::bind_group_layout(self.device()), I::vertex_layout());
        self.pipelines.insert(key, pipeline);
    }
    // Public API

    pub async fn init_window(&mut self, window: Arc<Window>) {
        self.size = window.inner_size();
        self.init_surface_and_device(window).await;
    }
    pub fn init(&mut self, asset_store: Arc<OnceLock<AssetStore>>) {
        self.asset_store = Some(asset_store);
        self.camera.zoom = 1.0;
        self.init_geometry();
        self.init_pipeline(self.size);
        self.init_camera();
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        // Janky late init hacks
        // if self.config.is_none() || self.cam {
        //     return;
        // }
        let config = self.config.as_mut().unwrap();
        config.width = width.max(1);
        config.height = height.max(1);
        self.surface
            .as_ref()
            .unwrap()
            .configure(self.device.as_ref().unwrap(), config);

        self.camera.viewport_width = width;
        self.camera.viewport_height = height;
        self.update_camera_buffer();

        self.msaa_texture = Some(self.create_msaa_texture());
    }

    pub fn write_camera_data(&mut self, camera: Camera) {
        self.camera = camera;
    }
    ///Camera buffer is a shared resource
    pub fn update_camera_buffer(&self) {
        let matrix = self.camera.build_matrix();
        self.queue().write_buffer(
            self.camera_buffer.as_ref().unwrap(),
            0,
            bytemuck::cast_slice(&matrix),
        );
    }

    /// Creates a new tilemap renderer from raw PNG bytes and initial tile data.
    /// Returns the tilemap index for later access via `renderer.tilemaps[idx]`.
    /// Maximum of 255 tiles per texture
    pub fn create_tilemap(
        &mut self,
        tex_bytes: &[u8],
        tile_data: &[u8],
        width: u32,
        height: u32,
        tile_size: u32,
    ) -> usize {
        let mut tilemap = TilemapRenderer::new(
            self.device(),
            self.config.as_ref().unwrap().format,
            self.camera_buffer.as_ref().unwrap(),
        );

        tilemap.update(
            self.device.as_ref().unwrap(),
            self.queue.as_ref().unwrap(),
            self.camera_buffer.as_ref().unwrap(),
            tex_bytes,
            tile_data,
            width,
            height,
            tile_size,
        );

        self.tilemaps.push(tilemap);
        self.tilemaps.len() - 1
    }
    /// Creates a new batch from an asset handle and an initial instance list.
    /// Returns the batch index for later access via `renderer.batches[idx]`.
    pub fn create_batch<I: bytemuck::Pod + InstanceLayout>(
        &mut self,
        asset_handle: AssetHandle,
        instances: &[I],
        pipeline_key: PipelineKey,
        
    ) -> usize {
        let tex_bytes = self
            .asset_store
            .as_ref()
            .unwrap()
            .get()
            .unwrap()
            .get_asset_by_handle(asset_handle)
            .unwrap()
            .data
            .as_ref()
            .unwrap();

        let texture = Texture::from_bytes(self.device(), self.queue(), tex_bytes, "batch_texture")
            .expect("Failed to load batch texture");

        let raw: Vec<u8> = bytemuck::cast_slice(instances).to_vec();
        let stride = std::mem::size_of::<I>();

        let instance_buffer = self.create_instance_buffer_raw(&raw, instances.len());
        //let bind_group = self.create_default_bind_group(&tex, &pipeline_key);
        let mut cam = match pipeline_key {
            PipelineKey::GuiShape => self.gui_camera_buffer.as_ref().unwrap(),
            PipelineKey::Sprite => self.camera_buffer.as_ref().unwrap(),
            PipelineKey::SpriteAdditive => self.camera_buffer.as_ref().unwrap(),
            PipelineKey::GuiText => self.gui_camera_buffer.as_ref().unwrap(),
            PipelineKey::Tilemap => self.camera_buffer.as_ref().unwrap(),
        };
        
        let bind_group_layout = I::bind_group_layout(self.device());
        let bind_group = I::bind_group(
            self.device(), &bind_group_layout, &cam, &texture);

        // ingest
        self.batches.push(Batch {
            bind_group_layout,
            pipeline_key,
            bind_group,
            instance_buffer,
            instance_capacity: instances.len(),
            num_instances: instances.len() as u32,
            _texture: texture,
            instances: raw,
            instance_stride: stride,
        });
        self.batches.len() - 1
    }

    fn create_instance_buffer_raw(&self, data: &[u8], count: usize) -> wgpu::Buffer {
        let capacity = (count * 2).max(1);
        let stride = if count > 0 { data.len() / count } else { 1 };
        let buffer = self.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("Instance Buffer"),
            size: (stride * capacity) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !data.is_empty() {
            self.queue().write_buffer(&buffer, 0, data);
        }
        buffer
    }
    // pub fn create_batch(
    //     &mut self,
    //     asset_handle: AssetHandle,
    //     instances: Vec<Instance>,
    //     pipeline_key: PipelineKey,
    // ) -> usize {
    //     // :(
    //     let tex_bytes = self
    //         .asset_store
    //         .as_ref()
    //         .unwrap()
    //         .get()
    //         .unwrap()
    //         .get_asset_by_handle(asset_handle)
    //         .unwrap()
    //         .data
    //         .as_ref()
    //         .unwrap();
    //     let tex = Texture::from_bytes(self.device(), self.queue(), tex_bytes, "batch_texture")
    //         .expect("Failed to load batch texture");

    //     let instance_buffer = self.make_instance_buffer(&instances);
    //     let bind_group = self.make_bind_group(&tex, &pipeline_key);

    //     let capacity = (instances.len() * 2).max(1);
    //     let batch = Batch {
    //         pipeline_key,
    //         num_instances: capacity as u32,
    //         instance_capacity: instances.len(),
    //         instances,
    //         instance_buffer,
    //         bind_group,
    //         _texture: tex,
    //     };

    //     self.batches.push(batch);
    //     self.batches.len() - 1
    // }
    fn create_msaa_texture(&self) -> wgpu::TextureView {
        let config = self.config.as_ref().unwrap();
        self.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("MSAA Texture"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: self.sample_count,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
    }


    /// KILLL at index and replace with new batch.
    // pub fn replace_batch(
    //     &mut self,
    //     idx: usize,
    //     tex_bytes: &[u8],
    //     instances: Vec<Instance>,
    //     pipeline_key: PipelineKey,
    // ) {
    //     let tex = Texture::from_bytes(self.device(), self.queue(), tex_bytes, "batch_texture")
    //         .expect("Failed to load batch texture");

    //     let instance_buffer = self.make_instance_buffer(&instances);
    //     let bind_group = self.make_bind_group(&tex, &pipeline_key);

    //     let batch = Batch {
    //         pipeline_key: pipeline_key,
    //         num_instances: instances.len() as u32,
    //         instance_capacity: instances.len(),
    //         instances,
    //         instance_buffer,
    //         bind_group,
    //         _texture: tex,
    //     };
    //     self.batches[idx] = batch;
    // }
    /// Replaces the texture on an existing batch (e.g. swapping a sprite sheet).
    ///

    // TO re implement this I would need to use the type to get bind group safely.
    // Instead pobably best to just destroy it
    //
//     pub fn set_batch_texture(&mut self, batch_idx: usize, tex_bytes: &[u8]) {
//         let tex = Texture::from_bytes(self.device(), self.queue(), tex_bytes, "batch_texture")
//             .expect("Failed to load batch texture");
//         let bind_group = self.create_default_bind_group(&tex, &self.batches[batch_idx].pipeline_key);
//
//         let batch = &mut self.batches[batch_idx];
//         batch.bind_group = bind_group;
//         batch._texture = tex;
//     }

    pub fn render(&mut self) -> Result<(), String> {
        self.update_camera_buffer();
        self.upload_instances();

        let surface = self.surface.as_ref().unwrap();
        let device = self.device();
        let queue = self.queue();

        let output = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Lost => return Err("Surface lost".into()),
            wgpu::CurrentSurfaceTexture::Timeout => return Err("Surface timeout".into()),
            wgpu::CurrentSurfaceTexture::Outdated => return Err("Surface outdated".into()),
            _ => return Err("Failed to acquire texture".into()),
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        self.record_render_pass(&mut enc, &view);

        queue.submit(std::iter::once(enc.finish()));
        output.present();
        Ok(())
    }
    // Initialization helpers
    async fn init_surface_and_device(&mut self, window: Arc<Window>) {
        println!("Init surface and device");
        let surface = self
            .instance
            .create_surface(window)
            .expect("Failed to create surface");

        let adapter = self
            .instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .expect("Failed to find adapter");

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("Failed to create device");
        self.surface = Some(surface);
        self.adapter = Some(adapter);
        self.device = Some(device);
        self.queue = Some(queue);
    }

    fn init_geometry(&mut self) {
        let vertices = [
            Vertex {
                position: [-0.5, 0.5],
                tex_coords: [0.0, 0.0],
            }, // top-left
            Vertex {
                position: [-0.5, -0.5],
                tex_coords: [0.0, 1.0],
            }, // bottom-left
            Vertex {
                position: [0.5, -0.5],
                tex_coords: [1.0, 1.0],
            }, // bottom-right
            Vertex {
                position: [0.5, 0.5],
                tex_coords: [1.0, 0.0],
            }, // top-right
        ];
        let indices: &[u16] = &[0, 1, 2, 0, 2, 3];
        self.num_indices = indices.len() as u32;

        self.vertex_buffer = Some(self.device().create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("Vertex Buffer"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            },
        ));

        self.index_buffer = Some(self.device().create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("Index Buffer"),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX,
            },
        ));
    }

    fn init_pipeline(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        let caps = self
            .surface
            .as_ref()
            .unwrap()
            .get_capabilities(self.adapter.as_ref().unwrap());
        let format = caps.formats[0];

        let alpha_mode = caps.alpha_modes[0];

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,

            // Force overide for alpha fix later with proper caps impl
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        self.surface
            .as_ref()
            .unwrap()
            .configure(self.device(), &config);
        self.config = Some(config);

        // let shader = self
        //     .device()
        //     .create_shader_module(wgpu::ShaderModuleDescriptor {
        //         label: Some("Shader"),
        //         source: wgpu::ShaderSource::Wgsl(include_str!("shaders/sprite.wgsl").into()),
        //     });

        let default_bind_group_layout =
            self.device()
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Bind Group Layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            // 0 — texture
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            // 1 — sampler
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            // 2 — camera uniform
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

        let _pipeline_layout =
            self.device()
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Pipeline Layout"),
                    bind_group_layouts: &[Some(&default_bind_group_layout)],
                    immediate_size: 0,
                });


        //self.bind_group_layout = Some(default_bind_group_layout);
        self.register_pipeline_keys();
    }

    fn register_pipeline_keys(&mut self) {
        // Register built-ins
        self.register_pipeline::<SpriteInstance>(
            PipelineKey::Sprite,
            PipelineConfig {
                shader_source: include_str!("shaders/sprite.wgsl"),
                blend: wgpu::BlendState::ALPHA_BLENDING,
            },
        );
        self.register_pipeline::<TilemapInstance>(
            PipelineKey::Tilemap,
            PipelineConfig {
                shader_source: include_str!("shaders/tilemap.wgsl"),
                blend: wgpu::BlendState::ALPHA_BLENDING,
            },
        );
        self.register_pipeline::<SpriteInstance>(
            PipelineKey::SpriteAdditive,
            PipelineConfig {
                shader_source: include_str!("shaders/sprite.wgsl"),
                blend: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            },
        );
        // gui
        self.register_pipeline::<GuiShapeInstance>(
            PipelineKey::GuiShape,
            PipelineConfig {
                shader_source: include_str!("shaders/gui_shape.wgsl"),
                blend: wgpu::BlendState::ALPHA_BLENDING,
            },
        );
        self.register_pipeline::<GuiCharInstance>(
            PipelineKey::GuiText,
            PipelineConfig {
                shader_source: include_str!("shaders/text.wgsl"),
                blend: wgpu::BlendState::ALPHA_BLENDING,
            }
        );

        self.msaa_texture = Some(self.create_msaa_texture());
    }

    fn init_camera(&mut self) {
        let config = self.config.as_ref().unwrap();
        self.camera.viewport_width = config.width;
        self.camera.viewport_height = config.height;

        let matrix = self.camera.build_matrix();
        self.camera_buffer = Some(self.device().create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("Camera Buffer"),
                contents: bytemuck::cast_slice(&matrix),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        ));
        let ui_matrix = Camera::build_screen_space_matrix(config.width, config.height);
        self.gui_camera_buffer = Some(self.device().create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("UI Camera Buffer"),
                contents: bytemuck::cast_slice(&ui_matrix),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        ));
    }

    // Batch helpers

    // I think this is no longer used

    fn make_instance_buffer(&self, instances: &[SpriteInstance]) -> wgpu::Buffer {
        // Allocate 2x requested capacity so moderate growth avoids reallocation
        let capacity = (instances.len() * 2).max(1);
        let buffer = self.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("Instance Buffer"),
            size: (std::mem::size_of::<SpriteInstance>() * capacity) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Write initial data
        self.queue()
            .write_buffer(&buffer, 0, bytemuck::cast_slice(instances));
        buffer
    }

//     fn create_default_bind_group(&self, tex: &Texture, pipeline_key: &PipelineKey) -> wgpu::BindGroup {
//         let camera_buf = match pipeline_key {
//             PipelineKey::GuiShape => self.gui_camera_buffer.as_ref().unwrap(),
//             PipelineKey::GuiText => self.gui_camera_buffer.as_ref().unwrap(),
//             _ => self.camera_buffer.as_ref().unwrap(),
//         };
//
//         self.device().create_bind_group(&wgpu::BindGroupDescriptor {
//             label: Some("Batch Bind Group"),
//             layout: self.bind_group_layout.as_ref().unwrap(),
//             entries: &[
//                 wgpu::BindGroupEntry {
//                     binding: 0,
//                     resource: wgpu::BindingResource::TextureView(&tex.view),
//                 },
//                 wgpu::BindGroupEntry {
//                     binding: 1,
//                     resource: wgpu::BindingResource::Sampler(&tex.sampler),
//                 },
//                 wgpu::BindGroupEntry {
//                     binding: 2,
//                     resource: camera_buf.as_entire_binding(),
//                 },
//             ],
//         })
//     }
    // need to destroy this
    // Perframe helpers
    pub fn update_tilemap(
        &mut self,
        idx: usize,
        tex_bytes: &[u8],
        tile_data: &[u8],
        width: u32,
        height: u32,
        tile_size: u32,
    ) {
        self.tilemaps[idx].update(
            self.device.as_ref().unwrap(),
            self.queue.as_ref().unwrap(),
            self.camera_buffer.as_ref().unwrap(),
            tex_bytes,
            tile_data,
            width,
            height,
            tile_size,
        );
    }

    fn upload_instances(&mut self) {
        for batch in &mut self.batches {
            // println!("batch stride {} capacity {}",
            //     batch.instance_stride, batch.instance_capacity);
            if batch.instances.is_empty() {
                continue;
            }

            let count = batch.instances.len() / batch.instance_stride;

            if count > batch.instance_capacity {
                let new_capacity = count * 2;
                batch.instance_buffer =
                    self.device.as_ref().unwrap().create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Instance Buffer (resized)"),
                        size: (batch.instance_stride * new_capacity) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                batch.instance_capacity = new_capacity;
            }

            batch.num_instances = count as u32;
            self.queue.as_ref().unwrap().write_buffer(
                &batch.instance_buffer,
                0,
                &batch.instances,
            );
        }
        self.purge_instances();
    }
    /// Overwrite data after upload
    fn purge_instances(&mut self) {
        for batch in self.batches.iter_mut() {
            for b in batch.instances.iter_mut() {
                *b = u8::MAX;
            }
        }
    } 
    fn record_render_pass(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let msaa_view = self.msaa_texture.as_ref().expect("MSAA texture not initialized");

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Main Render Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: msaa_view,        // render into MSAA texture
                resolve_target: Some(view), // resolve down to surface
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Discard, // MSAA texture doesn't need storing
                },
                depth_slice: None,
            })],
            ..Default::default()
        });


        // Migrate legacy tilemap to new solution

        // for tilemap in &self.tilemaps {
        //     tilemap.record(&mut rpass);
        // }

        rpass.set_vertex_buffer(0, self.vertex_buffer.as_ref().unwrap().slice(..));
        rpass.set_index_buffer(
            self.index_buffer.as_ref().unwrap().slice(..),
            wgpu::IndexFormat::Uint16,
        );

        for batch in &self.batches {
            if batch.num_instances == 0 {
                continue;
            }
            let pipeline = self
                .pipelines
                .get(&batch.pipeline_key)
                .expect("Batch references unregistered pipeline");
            rpass.set_pipeline(pipeline);
            rpass.set_bind_group(0, &batch.bind_group, &[]);
            rpass.set_vertex_buffer(1, batch.instance_buffer.slice(..));
            rpass.draw_indexed(0..self.num_indices, 0, 0..batch.num_instances);
        }
    }

    // Convenience accessors
    #[inline]
    fn device(&self) -> &wgpu::Device {
        // if let Some(device) = self.device.as_ref() {
        //     return device;
        // }
        self.device.as_ref().unwrap()
    }
    #[inline]
    pub fn queue(&self) -> &wgpu::Queue {
        self.queue.as_ref().unwrap()
    }
}

// self.pipeline = Some(self.device().create_render_pipeline(
//     &wgpu::RenderPipelineDescriptor {
//         label: Some("Quad Pipeline"),
//         layout: Some(&pipeline_layout),
//         vertex: wgpu::VertexState {
//             module: &shader,
//             entry_point: Some("vs_main"),
//             buffers: &[Vertex::layout(), Instance::layout()],
//             compilation_options: Default::default(),
//         },
//         fragment: Some(wgpu::FragmentState {
//             module: &shader,
//             entry_point: Some("fs_main"),

//             // Hopefully allows for alpha blending
//             targets: &[Some(wgpu::ColorTargetState {
//                 format,
//                 blend: Some(wgpu::BlendState::ALPHA_BLENDING),
//                 write_mask: wgpu::ColorWrites::COLOR,
//             })],
//             compilation_options: Default::default(),
//         }),
//         primitive: wgpu::PrimitiveState::default(),
//         depth_stencil: None,
//         multisample: wgpu::MultisampleState {
//             count: 4,
//             mask: !0,
//             alpha_to_coverage_enabled: false,
//         },
//         multiview_mask: None,
//         cache: None,
//     },
// ));
