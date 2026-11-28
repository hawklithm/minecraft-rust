//! Minimal Vulkan RHI (C3-1), ported from Pomme's `renderer/rhi/vulkan/`
//! (context.rs + swapchain.rs) but stripped of the GPU allocator (rust_client
//! uses `device.allocate_memory` directly) and the indirect-draw / present-wait
//! / memory-budget features (C3 only draws block faces, no indirect draws).
//!
//! Uses pyronyx 0.5.0 (Rust-idiomatic enum/constant names, not the ash
//! C-style names Pomme's own source shows — Pomme re-exports an ash-compatible
//! layer; pyronyx's native vk module is PascalCase). See work/FINDINGS_LEDGER.md E50.
//!
//! Headless boundary: `VulkanContext::new` needs a winit window (surface); the
//! unit tests only exercise instance creation + physical-device enumeration +
//! device creation + render-pass creation (no surface/swapchain). The full
//! swapchain + render-pass + present loop is exercised by the C3-4 integration.

use std::ffi::CStr;
use pyronyx::khr::surface::SurfacePhysicalDevice;
use pyronyx::raw_window_handle::{create_surface, get_required_extensions};
use pyronyx::{khr, vk};
use pyronyx::khr::swapchain::SwapchainDevice;
use raw_window_handle::{HasWindowHandle, HasDisplayHandle};
use winit::window::Window;

const APP_NAME: &[u8] = b"rust_client\0";
const ENGINE_NAME: &[u8] = b"rust_client engine\0";
const TEST_NAME: &[u8] = b"test\0";

fn app_cstr() -> &'static CStr {
    unsafe { CStr::from_bytes_with_nul_unchecked(APP_NAME) }
}
fn engine_cstr() -> &'static CStr {
    unsafe { CStr::from_bytes_with_nul_unchecked(ENGINE_NAME) }
}
fn test_cstr() -> &'static CStr {
    unsafe { CStr::from_bytes_with_nul_unchecked(TEST_NAME) }
}

/// C3-1 Vulkan context: instance + surface + physical device + device +
/// command pool. Mirrors Pomme `Context` (minus allocator / present-wait /
/// memory-budget / indirect-draw).
pub struct VulkanContext {
    pub instance: vk::Instance,
    pub surface: vk::SurfaceKHR,
    pub physical_device: vk::PhysicalDevice,
    pub device: vk::Device,
    pub graphics_family: u32,
    pub present_queue: vk::Queue,
    pub command_pool: vk::CommandPool,
    pub gpu_name: String,
    pub api_version: String,
}

const VK_API_VERSION: u32 = vk::API_VERSION_1_2;
const DEVICE_EXTENSIONS: &[&std::ffi::CStr] = &[khr::swapchain::NAME];

pub fn new(window: &Window) -> Result<VulkanContext, vk::Error> {
    let display_handle = window.display_handle().map_err(|_| vk::Error::Incomplete)?;
    let required: Vec<*const std::ffi::c_char> =
        get_required_extensions(display_handle.as_raw())?.to_vec();

    let app_info = vk::ApplicationInfo {
        application_name: app_cstr().as_ptr(),
        engine_name: engine_cstr().as_ptr(),
        api_version: VK_API_VERSION,
        ..Default::default()
    };
    let instance_info = vk::InstanceCreateInfo {
        application_info: &app_info,
        enabled_extension_count: required.len() as u32,
        enabled_extension_names: required.as_ptr(),
        ..Default::default()
    };
    let instance = unsafe { vk::Instance::create(&instance_info, None)? };
    let surface = window_surface(&instance, window)?;
    let physical_device = pick_physical_device(&instance, surface)?;
    let queue_family = pick_queue_family(&physical_device, surface)?;

    let (gpu_name, api_version) = {
        let props = physical_device.get_properties();
        let name = device_name(&props);
        let v = props.api_version;
        (
            name,
            format!(
                "Vulkan {}.{}.{}",
                vk::api_version_major(v),
                vk::api_version_minor(v),
                vk::api_version_patch(v)
            ),
        )
    };

    let queue_priority = 1.0f32;
    let queue_info = vk::DeviceQueueCreateInfo {
        queue_family_index: queue_family,
        queue_priorities: &queue_priority,
        queue_count: 1,
        ..Default::default()
    };
    let device_ext_names: Vec<*const std::ffi::c_char> = DEVICE_EXTENSIONS
        .iter()
        .map(|e| e.as_ptr())
        .collect();
    let device_info = vk::DeviceCreateInfo {
        queue_create_info_count: 1,
        queue_create_infos: &queue_info,
        enabled_extension_count: device_ext_names.len() as u32,
        enabled_extension_names: device_ext_names.as_ptr(),
        enabled_features: &vk::PhysicalDeviceFeatures {
            depth_clamp: physical_device.get_features().depth_clamp,
            ..Default::default()
        },
        ..Default::default()
    };
    let device = unsafe { physical_device.create_device(&device_info, None, &instance)? };
    let present_queue = unsafe { device.get_device_queue(queue_family, 0) };
    let pool_info = vk::CommandPoolCreateInfo {
        flags: vk::CommandPoolCreateFlags::ResetCommandBuffer,
        queue_family_index: queue_family,
        ..Default::default()
    };
    let command_pool = device.create_command_pool(&pool_info, None)?;

    Ok(VulkanContext {
        instance,
        surface,
        physical_device,
        device,
        graphics_family: queue_family,
        present_queue,
        command_pool,
        gpu_name,
        api_version,
    })
}

fn window_surface(instance: &vk::Instance, window: &Window) -> Result<vk::SurfaceKHR, vk::Error> {
    let display_handle = window.display_handle().map_err(|_| vk::Error::Incomplete)?;
    let window_handle = window.window_handle().map_err(|_| vk::Error::Incomplete)?;
    let display = display_handle.as_raw();
    let win = window_handle.as_raw();
    create_surface(instance, display, win)
}

fn pick_physical_device(
    instance: &vk::Instance,
    surface: vk::SurfaceKHR,
) -> Result<vk::PhysicalDevice, vk::Error> {
    let devices = unsafe { instance.enumerate_physical_devices()? };
    for device in devices.iter() {
        let families = device.get_queue_family_properties();
        for (fidx, f) in families.iter().enumerate() {
            if !f.queue_flags.contains(vk::QueueFlags::Graphics) {
                continue;
            }
            match device.get_surface_support(fidx as u32, surface) {
                Ok(true) => return Ok(*device),
                Ok(false) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Err(vk::Error::Incomplete)
}

fn pick_queue_family(
    device: &vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
) -> Result<u32, vk::Error> {
    let families = device.get_queue_family_properties();
    for (idx, f) in families.iter().enumerate() {
        if !f.queue_flags.contains(vk::QueueFlags::Graphics) {
            continue;
        }
        match device.get_surface_support(idx as u32, surface) {
            Ok(true) => return Ok(idx as u32),
            Ok(false) => {}
            Err(e) => return Err(e),
        }
    }
    Err(vk::Error::Incomplete)
}

fn device_name(props: &vk::PhysicalDeviceProperties) -> String {
    let name = &props.device_name;
    unsafe { CStr::from_ptr(name.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// Swapchain image count from surface caps. `maxImageCount == 0` means "no
/// upper limit" in Vulkan, not "zero images": clamping to it panicked with
/// `min > max` on Mesa lavapipe (`max = 0`), so the unlimited case only keeps
/// the minimum-two floor.
fn swapchain_image_count(min_image_count: u32, max_image_count: u32) -> u32 {
    let wanted = min_image_count.saturating_add(1).max(2);
    match max_image_count {
        0 => wanted,                  // unlimited: keep the two-image floor
        m if m >= 2 => wanted.min(m), // normal cap
        m => m,                       // driver's hard cap wins over the floor
    }
}

/// C3-1 swapchain: images + image views + depth texture. Mirrors Pomme
/// `Swapchain` (minus the GPU-allocator depth texture).
pub struct Swapchain {
    pub handle: vk::SwapchainKHR,
    pub images: Vec<vk::Image>,
    pub image_views: Vec<vk::ImageView>,
    pub format: vk::SurfaceFormatKHR,
    pub extent: vk::Extent2D,
    pub depth_image: vk::Image,
    pub depth_view: vk::ImageView,
}

impl Swapchain {
    pub fn new(ctx: &VulkanContext, width: u32, height: u32) -> Result<Self, vk::Error> {
        let caps = ctx
            .physical_device
            .get_surface_capabilities(ctx.surface)?;
        let formats = ctx.physical_device.get_surface_formats(ctx.surface)?;
        let present_modes = ctx
            .physical_device
            .get_surface_present_modes(ctx.surface)?;

        let format = [vk::Format::B8G8R8A8Unorm, vk::Format::R8G8B8A8Unorm]
            .iter()
            .copied()
            .find_map(|want| {
                formats
                    .iter()
                    .copied()
                    .find(|f| f.format == want && f.color_space == vk::ColorSpaceKHR::SrgbNonlinear)
            })
            .unwrap_or(formats[0]);

        let present_mode = present_modes
            .iter()
            .copied()
            .find(|m| *m == vk::PresentModeKHR::Fifo)
            .unwrap_or(vk::PresentModeKHR::Fifo);

        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: width.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: height.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };

        let image_count = swapchain_image_count(caps.min_image_count, caps.max_image_count);
        // TransferSrc on swapchain images is needed by C4's exit screenshot
        // (copy the last presented frame to a readback buffer → PNG). Every
        // desktop GPU exposes it; if a surface doesn't, fall back to
        // ColorAttachment-only and the screenshot is skipped by the caller.
        let image_usage = if caps
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TransferSrc)
        {
            vk::ImageUsageFlags::ColorAttachment | vk::ImageUsageFlags::TransferSrc
        } else {
            vk::ImageUsageFlags::ColorAttachment
        };
        let create = vk::SwapchainCreateInfoKHR {
            surface: ctx.surface,
            min_image_count: image_count,
            image_format: format.format,
            image_color_space: format.color_space,
            image_extent: extent,
            // pyronyx's Default leaves image_array_layers = 0, which is
            // invalid — the driver rejects the whole create with an
            // implementation-defined error (observed: OutOfDeviceMemory on
            // RTX 2060 SUPER). Same class of bug as E51/E53's
            // color_write_mask = 0. Vulkan swapchains are always 1 layer
            // here (no multiview).
            image_array_layers: 1,
            image_usage,
            image_sharing_mode: vk::SharingMode::Exclusive,
            pre_transform: if caps
                .supported_transforms
                .contains(vk::SurfaceTransformFlagsKHR::Identity)
            {
                vk::SurfaceTransformFlagsKHR::Identity
            } else {
                caps.current_transform
            },
            composite_alpha: vk::CompositeAlphaFlagsKHR::Opaque,
            present_mode,
            clipped: vk::TRUE,
            ..Default::default()
        };
        let handle = ctx.device.create_swapchain(&create, None)?;
        let images = ctx.device.get_swapchain_images(handle)?;
        let image_views = images
            .iter()
            .map(|img| {
                let ci = vk::ImageViewCreateInfo {
                    image: *img,
                    view_type: vk::ImageViewType::Type2D,
                    format: format.format,
                    components: vk::ComponentMapping {
                        r: vk::ComponentSwizzle::R,
                        g: vk::ComponentSwizzle::G,
                        b: vk::ComponentSwizzle::B,
                        a: vk::ComponentSwizzle::A,
                    },
                    subresource_range: vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::Color,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    },
                    ..Default::default()
                };
                ctx.device.create_image_view(&ci, None)
            })
            .collect::<Result<_, _>>()?;

        let depth_image = create_depth_image(&ctx.device, &ctx.physical_device, extent)?;
        let depth_view = {
            let ci = vk::ImageViewCreateInfo {
                image: depth_image,
                view_type: vk::ImageViewType::Type2D,
                format: vk::Format::D24UnormS8Uint,
                components: vk::ComponentMapping {
                    r: vk::ComponentSwizzle::R,
                    g: vk::ComponentSwizzle::G,
                    b: vk::ComponentSwizzle::B,
                    a: vk::ComponentSwizzle::A,
                },
                subresource_range: vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::Depth | vk::ImageAspectFlags::Stencil,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                },
                ..Default::default()
            };
            ctx.device.create_image_view(&ci, None)?
        };

        Ok(Swapchain {
            handle,
            images,
            image_views,
            format,
            extent,
            depth_image,
            depth_view,
        })
    }

    pub fn view_count(&self) -> usize {
        self.image_views.len()
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {} // swapchain freed with the device (C3-4 manages device lifetime)
}

/// Bare depth-stencil image (D24Unorm+S8Uint, 2D, depth-stencil attachment +
/// transfer dst), allocated from the first device-local memory type.
fn create_depth_image(
    device: &vk::Device,
    physical: &vk::PhysicalDevice,
    extent: vk::Extent2D,
) -> Result<vk::Image, vk::Error> {
    let create = vk::ImageCreateInfo {
        image_type: vk::ImageType::Type2D,
        format: vk::Format::D24UnormS8Uint,
        extent: vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        },
        mip_levels: 1,
        array_layers: 1,
        samples: vk::SampleCountFlags::Type1,
        tiling: vk::ImageTiling::Optimal,
        usage: vk::ImageUsageFlags::DepthStencilAttachment | vk::ImageUsageFlags::TransferDst,
        initial_layout: vk::ImageLayout::Undefined,
        ..Default::default()
    };
    let image = unsafe { device.create_image(&create, None)? };
    let props = physical.get_memory_properties();
    let req = unsafe { device.get_image_memory_requirements(image) };
    let mut best_type = 0u32;
    for (i, mt) in props.memory_types.iter().enumerate() {
        if (req.memory_type_bits & (1 << i)) != 0
            && mt.property_flags.contains(vk::MemoryPropertyFlags::DeviceLocal)
        {
            best_type = i as u32;
            break;
        }
    }
    let alloc = vk::MemoryAllocateInfo {
        allocation_size: req.size,
        memory_type_index: best_type,
        ..Default::default()
    };
    let memory = unsafe { device.allocate_memory(&alloc, None)? };
    unsafe { device.bind_image_memory(image, memory, 0)? };
    Ok(image)
}

/// Render pass: one subpass, color (swapchain) + depth-stencil attachments,
/// color load Clear + depth load Clear.
pub fn create_render_pass(device: &vk::Device) -> Result<vk::RenderPass, vk::Error> {
    let color = vk::AttachmentDescription {
        format: vk::Format::B8G8R8A8Unorm,
        samples: vk::SampleCountFlags::Type1,
        load_op: vk::AttachmentLoadOp::Clear,
        store_op: vk::AttachmentStoreOp::Store,
        initial_layout: vk::ImageLayout::Undefined,
        final_layout: vk::ImageLayout::PresentSrcKHR,
        ..Default::default()
    };
    let depth = vk::AttachmentDescription {
        format: vk::Format::D24UnormS8Uint,
        samples: vk::SampleCountFlags::Type1,
        load_op: vk::AttachmentLoadOp::Clear,
        store_op: vk::AttachmentStoreOp::DontCare,
        initial_layout: vk::ImageLayout::Undefined,
        final_layout: vk::ImageLayout::DepthStencilAttachmentOptimal,
        ..Default::default()
    };
    let attachments = [color, depth];
    let color_ref = vk::AttachmentReference {
        attachment: 0,
        layout: vk::ImageLayout::ColorAttachmentOptimal,
    };
    let depth_ref = vk::AttachmentReference {
        attachment: 1,
        layout: vk::ImageLayout::DepthStencilAttachmentOptimal,
    };
    let subpass = vk::SubpassDescription {
        pipeline_bind_point: vk::PipelineBindPoint::Graphics,
        color_attachment_count: 1,
        color_attachments: &color_ref,
        depth_stencil_attachment: &depth_ref,
        ..Default::default()
    };
    let subpasses = [subpass];
    let create = vk::RenderPassCreateInfo {
        attachment_count: attachments.len() as u32,
        attachments: attachments.as_ptr(),
        subpass_count: subpasses.len() as u32,
        subpasses: subpasses.as_ptr(),
        ..Default::default()
    };
    unsafe { device.create_render_pass(&create, None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `maxImageCount == 0` means unlimited in Vulkan. The old clamp panicked
    /// (`min > max`, min = 2, max = 0) on Mesa lavapipe before the window ever
    /// opened.
    #[test]
    fn swapchain_image_count_handles_unlimited_and_capped_maxima() {
        assert_eq!(swapchain_image_count(2, 0), 3, "unlimited max keeps min+1");
        assert_eq!(swapchain_image_count(3, 0), 4);
        assert_eq!(swapchain_image_count(1, 0), 2, "floor stays at two");
        assert_eq!(swapchain_image_count(2, 8), 3);
        assert_eq!(swapchain_image_count(5, 3), 3, "cap below min+1 is honoured");
        assert_eq!(swapchain_image_count(1, 1), 1, "driver hard cap wins");
    }

    /// Headless probe: the loader enumerates at least one graphics physical device.
    #[test]
    fn vulkan_enumerates_a_graphics_physical_device() {
        let app_info = vk::ApplicationInfo {
            application_name: test_cstr().as_ptr(),
            engine_name: test_cstr().as_ptr(),
            api_version: vk::API_VERSION_1_2,
            ..Default::default()
        };
        let instance = unsafe {
            vk::Instance::create(
                &vk::InstanceCreateInfo {
                    application_info: &app_info,
                    ..Default::default()
                },
                None,
            )
        }
        .expect("instance create");
        let devices = unsafe { instance.enumerate_physical_devices() }.expect("enumerate");
        assert!(!devices.is_empty(), "no physical devices");
        let has_graphics = devices.iter().any(|d| {
            d.get_queue_family_properties()
                .iter()
                .any(|f| f.queue_flags.contains(vk::QueueFlags::Graphics))
        });
        assert!(has_graphics, "no graphics-capable device");
    }

    /// Device creation (no surface) + render pass creation.
    #[test]
    fn vulkan_device_create_and_render_pass() {
        let app_info = vk::ApplicationInfo {
            application_name: test_cstr().as_ptr(),
            engine_name: test_cstr().as_ptr(),
            api_version: vk::API_VERSION_1_2,
            ..Default::default()
        };
        let instance = unsafe {
            vk::Instance::create(
                &vk::InstanceCreateInfo {
                    application_info: &app_info,
                    ..Default::default()
                },
                None,
            )
        }
        .expect("instance create");
        let devices = unsafe { instance.enumerate_physical_devices() }.expect("enumerate");
        let physical = devices
            .iter()
            .find(|d| {
                d.get_queue_family_properties()
                    .iter()
                    .any(|f| f.queue_flags.contains(vk::QueueFlags::Graphics))
            })
            .expect("no graphics device");
        let family = physical
            .get_queue_family_properties()
            .iter()
            .enumerate()
            .find(|(_, f)| f.queue_flags.contains(vk::QueueFlags::Graphics))
            .expect("no graphics family")
            .0 as u32;
        let priorities: &[f32] = &[1.0];
        let qi = vk::DeviceQueueCreateInfo {
            queue_family_index: family,
            queue_priorities: priorities.as_ptr(),
            queue_count: 1,
            ..Default::default()
        };
        let di = vk::DeviceCreateInfo {
            queue_create_info_count: 1,
            queue_create_infos: &qi,
            enabled_features: &vk::PhysicalDeviceFeatures::default(),
            ..Default::default()
        };
        let device = unsafe { physical.create_device(&di, None, &instance) }
            .expect("device create");
        let rp = create_render_pass(&device).expect("render pass create");
        unsafe {
            device.destroy_render_pass(rp, None);
            device.destroy(None);
        }
    }
}
