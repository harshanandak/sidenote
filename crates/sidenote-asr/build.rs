//! Links the Vulkan loader lazily on Windows, as Hex does: `vulkan-1.dll` ships with the
//! GPU driver, so a missing or Vulkan 1.0 loader must not stop the worker at launch.

fn main() {
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let x64 = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64");
    let vulkan = std::env::var_os("CARGO_FEATURE_VULKAN").is_some();
    if windows && msvc && x64 && vulkan {
        if let Some(sdk) = std::env::var_os("VULKAN_SDK") {
            println!(
                "cargo:rustc-link-search=native={}",
                std::path::Path::new(&sdk).join("Lib").display()
            );
        }
        println!("cargo:rustc-link-arg=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-lib=delayimp");
    }
}
