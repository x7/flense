fn main() {
    println!("cargo:rerun-if-changed=assets/flense.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|s| s == "windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/flense.ico").set("ProductName", "Flense").set("FileDescription", "Flense");
        res.compile().expect("adding the icon");
    }
}
