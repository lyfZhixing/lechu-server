fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set("ProductName", "乐触助手");
        res.set("FileDescription", "乐触 Windows 蓝牙伴侣助手");
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
