fn main() {
    println!("cargo:rerun-if-env-changed=TALUNE_LASTFM_API_KEY");
    println!("cargo:rerun-if-env-changed=TALUNE_LASTFM_API_SECRET");
}
