fn main() {
    let _ = (
        media_engine::crate_ready(),
        gpu_compositor::crate_ready(),
        audio_engine::crate_ready(),
    );
    println!("CollieCut spike-app scaffold");
}
