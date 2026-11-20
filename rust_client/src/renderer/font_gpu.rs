//! One owned font image, uploaded once and kept across swapchain recreation.
use super::font_atlas::{self, FontAtlas};
use super::frame::{make_buffer, make_image_layers, make_image_view_array, upload_host};
use super::rhi::VulkanContext;
use pyronyx::vk;

fn checked<T>(result: Result<T,vk::Error>, label: &str) -> Result<T,String> {
    result.map_err(|error| format!("{label}: {error:?}"))
}

pub(crate) struct FontImage {
    device: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
}

impl Drop for FontImage {
    fn drop(&mut self) {
        let _ = self.device.wait_idle();
        unsafe {
            if self.view != vk::ImageView::null() { self.device.destroy_image_view(self.view,None); }
            if self.image != vk::Image::null() { self.device.destroy_image(self.image,None); }
            if self.memory != vk::DeviceMemory::null() { self.device.free_memory(self.memory,None); }
        }
    }
}

struct Upload {
    device: vk::Device,
    pool: vk::CommandPool,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    command: Option<vk::CommandBuffer>,
    fence: vk::Fence,
    submitted: bool,
}
impl Drop for Upload {
    fn drop(&mut self) {
        if self.submitted { let _ = self.device.wait_idle(); }
        unsafe {
            if self.fence != vk::Fence::null() { self.device.destroy_fence(self.fence,None); }
            if let Some(command) = self.command { self.device.free_command_buffers(self.pool,&[command.handle()]); }
            if self.buffer != vk::Buffer::null() { self.device.destroy_buffer(self.buffer,None); }
            if self.memory != vk::DeviceMemory::null() { self.device.free_memory(self.memory,None); }
        }
    }
}

impl FontImage {
    pub fn new(ctx: &VulkanContext) -> Result<Self,String> {
        let fallback;
        let atlas = match font_atlas::global() {
            Some(atlas) => atlas,
            None => { fallback = FontAtlas::white(); &fallback }
        };
        Self::upload(ctx,atlas.side,atlas.layers,vk::Format::R8Unorm,&atlas.pixels)
    }
    pub fn rgba(ctx:&VulkanContext,side:u32,layers:u32,pixels:&[u8])->Result<Self,String>{
        let length=(side as usize).checked_mul(side as usize).and_then(|n|n.checked_mul(layers as usize)).and_then(|n|n.checked_mul(4)).ok_or("HUD RGBA size overflow")?;
        if side==0||layers==0||length!=pixels.len()||length>super::item_icons::MAX_PIXEL_BYTES{return Err("invalid bounded HUD RGBA image".into());}
        Self::upload(ctx,side,layers,vk::Format::R8G8B8A8Unorm,pixels)
    }
    fn upload(ctx:&VulkanContext,side:u32,layers:u32,format:vk::Format,pixels:&[u8])->Result<Self,String>{
        let mut image = Self { device: ctx.device.clone(), image: vk::Image::null(),
            memory: vk::DeviceMemory::null(), view: vk::ImageView::null() };
        (image.image,image.memory) = make_image_layers(&ctx.device,&ctx.physical_device,
            side,side,layers,format,
            vk::ImageUsageFlags::TransferDst | vk::ImageUsageFlags::Sampled)?;
        image.view = make_image_view_array(&ctx.device,image.image,format,
            vk::ImageAspectFlags::Color,layers)?;
        let mut upload = Upload { device: ctx.device.clone(), pool: ctx.command_pool,
            buffer: vk::Buffer::null(), memory: vk::DeviceMemory::null(), command: None,
            fence: vk::Fence::null(), submitted: false };
        (upload.buffer,upload.memory) = make_buffer(&ctx.device,&ctx.physical_device,
            pixels.len() as u64,vk::BufferUsageFlags::TransferSrc,
            vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent)?;
        upload_host(&ctx.device,upload.memory,pixels)?;
        let mut commands = [vk::CommandBuffer::null()];
        checked(unsafe { ctx.device.allocate_command_buffers(&vk::CommandBufferAllocateInfo {
            command_pool: ctx.command_pool, level: vk::CommandBufferLevel::Primary,
            command_buffer_count: 1, ..Default::default()
        },&mut commands) },"font command buffer")?;
        let command = commands[0]; upload.command = Some(command);
        checked(command.begin(&vk::CommandBufferBeginInfo {
            flags: vk::CommandBufferUsageFlags::OneTimeSubmit, ..Default::default()
        }),"font begin")?;
        let barrier = |old,new,src,dst| vk::ImageMemoryBarrier {
            src_access_mask: src, dst_access_mask: dst, old_layout: old, new_layout: new,
            src_queue_family_index: vk::QUEUE_FAMILY_IGNORED, dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
            image: image.image, subresource_range: vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::Color, base_mip_level: 0, level_count: 1,
                base_array_layer: 0, layer_count: layers,
            }, ..Default::default()
        };
        command.pipeline_barrier(vk::PipelineStageFlags::TopOfPipe,vk::PipelineStageFlags::Transfer,
            vk::DependencyFlags::empty(),&[],&[],&[barrier(vk::ImageLayout::Undefined,
                vk::ImageLayout::TransferDstOptimal,vk::AccessFlags::empty(),vk::AccessFlags::TransferWrite)]);
        command.copy_buffer_to_image(upload.buffer,image.image,vk::ImageLayout::TransferDstOptimal,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::Color,
                    mip_level: 0, base_array_layer: 0, layer_count: layers },
                image_extent: vk::Extent3D { width: side, height: side, depth: 1 },
                ..Default::default()
            }]);
        command.pipeline_barrier(vk::PipelineStageFlags::Transfer,vk::PipelineStageFlags::FragmentShader,
            vk::DependencyFlags::empty(),&[],&[],&[barrier(vk::ImageLayout::TransferDstOptimal,
                vk::ImageLayout::ShaderReadOnlyOptimal,vk::AccessFlags::TransferWrite,vk::AccessFlags::ShaderRead)]);
        checked(command.end(),"font end")?;
        upload.fence = checked(ctx.device.create_fence(&vk::FenceCreateInfo::default(),None),"font fence")?;
        let handles = [command.handle()];
        checked(ctx.present_queue.submit(&[vk::SubmitInfo {
            command_buffer_count: 1, command_buffers: handles.as_ptr(), ..Default::default()
        }],upload.fence),"font submit")?;
        upload.submitted = true;
        checked(ctx.device.wait_for_fences(&[upload.fence],true,u64::MAX),"font upload wait")?;
        upload.submitted = false;
        Ok(image)
    }
}
