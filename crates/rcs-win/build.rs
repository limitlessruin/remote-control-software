fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../assets/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("ProductName", "RCS Remote Control");
        res.set("FileDescription", "RCS Low-Latency Cross-Platform Remote Control");
        res.compile().expect("failed to compile Windows icon resource");
    }
}
