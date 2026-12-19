#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    crabcache::fuzz_api::load_snapshot(data);
});
