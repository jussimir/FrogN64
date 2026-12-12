#[allow(dead_code)]
#[path = "../examples/pond.rs"]
mod pond;

use frogn64_core::{Machine, RAM_SIZE};

fn image(machine: &Machine<'_, &[u8]>) -> Vec<u32> {
    let f = machine.frame().expect("VI enabled");
    assert_eq!((f.width(), f.height()), (320, 240));
    let mut pixels = Vec::with_capacity(f.width() * f.height());
    for y in 0..f.height() {
        for x in 0..f.width() {
            pixels.push(f.pixel(x, y).unwrap());
        }
    }
    pixels
}

#[test]
fn move_frog_and_restore_background() {
    let rom = pond::cartridge();
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    assert_eq!(machine.header().name, *b"Frog Pond           ");
    machine.run(16_384).unwrap();
    let initial = image(&machine);
    assert_eq!(initial[56 * 320 + 234], 0xffce_f7ff); // Moon
    assert_eq!(initial[164 * 320 + 160], 0xff4a_d663); // Frog
    machine.set_controller(0x0900, 0, 0); // Up and right
    machine.run(16_384 * 6).unwrap();
    let moved = image(&machine);
    assert_ne!(moved[164 * 320 + 160], initial[164 * 320 + 160]);
    assert_eq!(moved[140 * 320 + 184], initial[164 * 320 + 160]);
    machine.set_controller(0x0600, 0, 0);
    machine.run(16_384 * 6).unwrap();
    assert!(image(&machine) == initial, "Sprite left a trail");
}

#[test]
fn sprite_stays_inside_rdram_frame() {
    let rom = pond::cartridge();
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    machine.set_controller(0x0500, 0, 0); // Down and right
    machine.run(16_384 * 40).unwrap();
    let corner = image(&machine);
    assert_eq!(corner[216 * 320 + 296], 0xff4a_d663);
    machine.run(16_384 * 3).unwrap();
    assert!(image(&machine) == corner, "Sprite moved beyond the edge");
    for start in [0x20_0000, 0x24_0000] {
        assert!(
            machine.ram()[start + 320 * 240 * 2..start + 0x40000]
                .iter()
                .all(|&byte| byte == 0)
        );
    }
}
