// Puts the icon and product name into the Windows executable.
fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/nimbleclips.ico");
        res.set("ProductName", "NimbleClips");
        res.set("FileDescription", "NimbleClips");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
