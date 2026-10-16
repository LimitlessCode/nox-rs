//! Device-side proof for the Rust transfer path. Owner: w2.
//!
//! Contract: print "SELFTEST: PASS" and exit 0 only if every step below really
//! happened, and leave the phone exactly as it was found (no row, no file).
//!
//! Steps it must perform:
//!   1. current_user() reaches the device
//!   2. write a small uniquely named PNG to /tmp
//!   3. push() it and get a content:// uri back
//!   4. assert the MediaStore has a row for that name (adb content query)
//!   5. share_uri() with a dry-run flag (never actually launch Instagram here)
//!   6. delete the MediaStore row AND the staged file, then assert both are gone
use nox_rs::transfer;

fn main() {
    let cfg = transfer::Cfg::from_env();
    match transfer::self_test(&cfg) {
        Ok(()) => {
            println!("SELFTEST: PASS");
        }
        Err(e) => {
            println!("SELFTEST: FAIL {e}");
            std::process::exit(1);
        }
    }
}
