//! Windows forwarding entry point for pyronyx's Vulkan loader symbol.
//!
//! `pyronyx` declares `vkGetInstanceProcAddr` as an external function and its
//! Windows build script links `vulkan-1.lib` only when `VULKAN_SDK` is set.
//! The Vulkan runtime already installs `vulkan-1.dll`; resolve the official
//! loader export from System32 and forward calls to it. The module is kept
//! loaded for process lifetime, as Vulkan dispatch function pointers depend on
//! the loader remaining resident.

use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

use pyronyx::vk;

type GetInstanceProcAddr =
    unsafe extern "system" fn(vk::vkInstance, *const c_char) -> vk::PFN_vkVoidFunction;

const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
const VULKAN_DLL_NAME: &[u16] = &[
    b'v' as u16,
    b'u' as u16,
    b'l' as u16,
    b'k' as u16,
    b'a' as u16,
    b'n' as u16,
    b'-' as u16,
    b'1' as u16,
    b'.' as u16,
    b'd' as u16,
    b'l' as u16,
    b'l' as u16,
    0,
];

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(file_name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

static GET_INSTANCE_PROC_ADDR: OnceLock<Option<GetInstanceProcAddr>> = OnceLock::new();

fn get_instance_proc_addr() -> Option<GetInstanceProcAddr> {
    *GET_INSTANCE_PROC_ADDR.get_or_init(|| unsafe {
        let module = LoadLibraryExW(
            VULKAN_DLL_NAME.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return None;
        }

        let address = GetProcAddress(module, b"vkGetInstanceProcAddr\0".as_ptr());
        if address.is_null() {
            return None;
        }

        // The resolved export has Vulkan's declared system ABI. Keep `module`
        // loaded for process lifetime so all returned dispatch pointers stay valid.
        Some(std::mem::transmute::<*mut c_void, GetInstanceProcAddr>(
            address,
        ))
    })
}

/// Forwards pyronyx's external symbol to the real system Vulkan loader.
/// Returning `None` preserves Vulkan API failure semantics if the runtime
/// loader or export is unavailable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkGetInstanceProcAddr(
    instance: vk::vkInstance,
    name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    match get_instance_proc_addr() {
        Some(loader) => unsafe { loader(instance, name) },
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_global_instance_creation_lookup_to_system_loader() {
        let name = b"vkCreateInstance\0";
        let function =
            unsafe { vkGetInstanceProcAddr(vk::vkInstance::null(), name.as_ptr().cast()) };
        assert!(
            function.is_some(),
            "system Vulkan loader did not resolve vkCreateInstance"
        );
    }
}
