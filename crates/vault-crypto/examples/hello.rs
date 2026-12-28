//! Says what Windows answers about Windows Hello on this computer. Asks no prompt and makes no key:
//! cargo run -p vault-crypto --example hello
#[cfg(windows)]
fn main() {
    use vault_crypto::hello::{System, Windows};
    let asked = std::time::Instant::now();
    let supported = System.supported();
    println!("Windows Hello set up for this account: {supported:?} (answered in {:?})", asked.elapsed());
    let again = std::time::Instant::now();
    let _ = System.supported();
    println!("Asked again: {:?}", again.elapsed());
    let (create, sign) = vault_crypto::hello::prompts_for_window();
    println!("Prompts tied to the app's window (Windows 11 24H2 or later): create {create}, sign {sign}");
}
#[cfg(not(windows))]
fn main() {}
