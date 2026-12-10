#[cfg(not(feature = "desktop"))]
include!("preview.rs");

#[cfg(feature = "desktop")]
mod desktop;

#[cfg(feature = "desktop")]
fn main() {
    desktop::mount();
}
