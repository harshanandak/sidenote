//! The x64 Windows Vulkan loader probe adapted from Hex `src/windows/vulkan.rs`
//! (MIT), reduced to the ASR worker's one question before ggml starts: whether
//! the driver reports a physical GPU. A loader that is absent, too old, or
//! unable to answer counts as no usable GPU.

use std::sync::OnceLock;

/// Whether the Vulkan loader lists at least one physical GPU, asked once per
/// worker process before transcribe.cpp registers its backends.
pub(crate) fn lists_a_gpu() -> bool {
    static LISTS: OnceLock<bool> = OnceLock::new();
    *LISTS.get_or_init(|| match physical_device_count() {
        Ok(count) if count > 0 => true,
        Ok(_) => {
            eprintln!("sidenote-asr: the Vulkan loader lists no GPU; transcribing on the CPU");
            false
        }
        Err(result) => {
            eprintln!(
                "sidenote-asr: the Vulkan loader could not list the GPUs (VkResult {result}); transcribing on the CPU"
            );
            false
        }
    })
}

/// How many GPUs the Vulkan loader lists, or the `VkResult` that kept it from
/// answering. Only `VK_SUCCESS` counts: a count query answered with
/// `VK_INCOMPLETE` describes no device ggml could use.
fn physical_device_count() -> Result<u32, i32> {
    use std::ffi::{c_char, c_void};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const UNAVAILABLE: i32 = -3;
    const API_VERSION_1_2: u32 = (1 << 22) | (2 << 12);

    #[repr(C)]
    struct ApplicationInfo {
        s_type: i32,
        p_next: *const c_void,
        application_name: *const c_char,
        application_version: u32,
        engine_name: *const c_char,
        engine_version: u32,
        api_version: u32,
    }

    #[repr(C)]
    struct InstanceCreateInfo {
        s_type: i32,
        p_next: *const c_void,
        flags: u32,
        application_info: *const ApplicationInfo,
        enabled_layer_count: u32,
        enabled_layer_names: *const *const c_char,
        enabled_extension_count: u32,
        enabled_extension_names: *const *const c_char,
    }

    type Instance = *mut c_void;
    type CreateInstance =
        unsafe extern "system" fn(*const InstanceCreateInfo, *const c_void, *mut Instance) -> i32;
    type EnumeratePhysicalDevices =
        unsafe extern "system" fn(Instance, *mut u32, *mut *mut c_void) -> i32;
    type DestroyInstance = unsafe extern "system" fn(Instance, *const c_void);

    let name: Vec<u16> = "vulkan-1.dll\0".encode_utf16().collect();
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module.is_null() {
        return Err(UNAVAILABLE);
    }
    let (create, enumerate, destroy) = unsafe {
        (
            GetProcAddress(module, c"vkCreateInstance".as_ptr().cast()),
            GetProcAddress(module, c"vkEnumeratePhysicalDevices".as_ptr().cast()),
            GetProcAddress(module, c"vkDestroyInstance".as_ptr().cast()),
        )
    };
    let (Some(create), Some(enumerate), Some(destroy)) = (create, enumerate, destroy) else {
        return Err(UNAVAILABLE);
    };
    let create: CreateInstance = unsafe { std::mem::transmute(create) };
    let enumerate: EnumeratePhysicalDevices = unsafe { std::mem::transmute(enumerate) };
    let destroy: DestroyInstance = unsafe { std::mem::transmute(destroy) };
    let application = ApplicationInfo {
        s_type: 0,
        p_next: std::ptr::null(),
        application_name: c"sidenote-asr".as_ptr(),
        application_version: 0,
        engine_name: std::ptr::null(),
        engine_version: 0,
        api_version: API_VERSION_1_2,
    };
    let info = InstanceCreateInfo {
        s_type: 1,
        p_next: std::ptr::null(),
        flags: 0,
        application_info: &application,
        enabled_layer_count: 0,
        enabled_layer_names: std::ptr::null(),
        enabled_extension_count: 0,
        enabled_extension_names: std::ptr::null(),
    };
    let mut instance: Instance = std::ptr::null_mut();
    let created = unsafe { create(&info, std::ptr::null(), &mut instance) };
    if created != 0 || instance.is_null() {
        return Err(if created != 0 { created } else { UNAVAILABLE });
    }
    let listed = list_physical_devices(instance, enumerate);
    unsafe { destroy(instance, std::ptr::null()) };
    listed
}

/// Lists `instance`'s GPUs the way ggml does: first a count, then that many
/// device handles. Either call answering anything but `VK_SUCCESS`, or the
/// second call reducing the count to zero, means there is no usable GPU here.
fn list_physical_devices(
    instance: *mut std::ffi::c_void,
    enumerate: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *mut u32,
        *mut *mut std::ffi::c_void,
    ) -> i32,
) -> Result<u32, i32> {
    const IMPLAUSIBLE: i32 = -3;
    const MAX_DEVICES: u32 = 1024;

    let mut count = 0u32;
    let listed = unsafe { enumerate(instance, &mut count, std::ptr::null_mut()) };
    if listed != 0 {
        return Err(listed);
    }
    if count == 0 {
        return Ok(0);
    }
    if count > MAX_DEVICES {
        return Err(IMPLAUSIBLE);
    }
    let mut devices = vec![std::ptr::null_mut(); count as usize];
    let listed = unsafe { enumerate(instance, &mut count, devices.as_mut_ptr()) };
    if listed != 0 { Err(listed) } else { Ok(count) }
}
