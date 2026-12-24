//! Puts the icon and the program's name into monitor-panel.exe, so File Explorer,
//! Task Manager and the tray show them.
fn main() {
    println!("cargo:rerun-if-changed=monitor-panel.ico");
    let mut about = winresource::WindowsResource::new();
    about.set_icon_with_id("monitor-panel.ico", "1").set("FileDescription", "Monitor Panel").set("ProductName", "Monitor Panel");
    about.compile().expect("could not add the icon to the program");
}
