//! Embeds the icon and the version details into `ruflow.exe`.

fn main() {
    println!("cargo:rerun-if-changed=assets/ru-flow.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/ru-flow.ico")
        .set("ProductName", "ru-flow")
        .set("FileDescription", "ru-flow")
        .set("LegalCopyright", "Apache-2.0, the ru-flow authors")
        .compile()
        .expect("could not embed the Windows resources");
}
