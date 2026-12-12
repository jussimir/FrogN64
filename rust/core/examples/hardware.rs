//! Validate both independent diagnostic cartridges before packaging them.
#[path = "../../diagnostic/checks.rs"]
mod checks;

use frogn64_core::{BootMode, EXPANDED_RAM_SIZE, Machine, RAM_SIZE};

fn main() {
    let dir = std::path::PathBuf::from(std::env::args_os().nth(1).expect("game folder"));
    let hardware = std::fs::read(dir.join("Tests/Hardware.z64")).unwrap();
    let pond = std::fs::read(dir.join("Roms/Frog Pond.z64")).unwrap();
    for size in [RAM_SIZE, EXPANDED_RAM_SIZE] {
        let mut ram = vec![0; size];
        let mut probe = Machine::boot_with_mode(&hardware[..], &mut ram, BootMode::Ipl3).unwrap();
        probe.run(256).unwrap();
        println!(
            "{size} bytes, PC {:08x}  s0..s7 {:x?}",
            probe.cpu().pc(),
            &probe.cpu().registers()[16..24]
        );
        checks::probe(&probe).unwrap();
        let mut game = Machine::boot(&pond[..], &mut ram).unwrap();
        let mut matches = true;
        for i in 0..checks::FRAMES {
            game.set_controller(checks::buttons(i), 0, 0);
            game.run(checks::BATCH).unwrap();
            if let Some(expected) = checks::reference(i) {
                let hash = checks::fingerprint(game.frame().expect("VI disabled")).unwrap();
                println!("Frog Pond step {i}  {hash:08x}");
                matches &= hash == expected;
            }
        }
        assert!(matches, "Frog Pond image mismatch");
    }
}
