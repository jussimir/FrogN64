// SPDX-License-Identifier: GPL-2.0-or-later
#![no_main]
#![no_std]
extern crate alloc;

mod benchmark;
mod hardware;
mod screen;
mod storage;

use alloc::{format, string::String, vec::Vec};
use frogn64_core::{BootMode, EXPANDED_RAM_SIZE, Machine, RAM_SIZE};
use psp::{input::Controller, sys::CtrlButtons as Key};
use screen::*;
use storage::{Browser, DEMO, Rom};

psp::module!("FrogN64 Rust", 0, 3);

const MENU: [&str; 6] = [
    "Load game",
    "Recent games",
    "Frog Pond demo",
    "Emulator settings",
    "About FrogN64",
    "Exit to XMB",
];
const PAUSE: [&str; 3] = ["Return to game", "Restart game", "Return to main menu"];
const ROWS: usize = 16;
const BUDGET: u32 = 16_384;

struct Pad {
    ctrl: Controller,
    held: i32,
    repeat: u8,
    blocked: Key,
}

impl Pad {
    fn poll(&mut self) -> i32 {
        self.ctrl.update();
        self.blocked &= self.ctrl.raw().buttons;
        let dir = if self.ctrl.is_held(Key::UP) || self.ctrl.analog_y() < 55 {
            -1
        } else if self.ctrl.is_held(Key::DOWN) || self.ctrl.analog_y() > 201 {
            1
        } else {
            0
        };
        if dir != self.held {
            self.held = dir;
            self.repeat = 15;
            dir
        } else if self.repeat == 0 {
            self.repeat = 4;
            dir
        } else {
            self.repeat -= 1;
            0
        }
    }

    fn hit(&self, k: Key) -> bool {
        self.ctrl.is_pressed(k)
    }
    fn confirm(&self) -> bool {
        self.hit(Key::CROSS) || self.hit(Key::START)
    }

    // A key that confirms a menu choice must be released before reaching the guest.
    fn leave_menu(&mut self) {
        self.blocked = self.ctrl.raw().buttons;
    }

    fn sample(&self, machine: &mut Machine<'_, Rom>) {
        let mut buttons = 0;
        for (key, bit) in [
            (Key::CROSS, 0x8000),
            (Key::SQUARE, 0x4000),
            (Key::LTRIGGER, 0x2000),
            (Key::START, 0x1000),
            (Key::UP, 0x800),
            (Key::DOWN, 0x400),
            (Key::LEFT, 0x200),
            (Key::RIGHT, 0x100),
            (Key::RTRIGGER, 0x10),
            (Key::TRIANGLE, 8),
            (Key::CIRCLE, 1),
        ] {
            if self.ctrl.is_held(key) && !self.blocked.contains(key) {
                buttons |= bit;
            }
        }
        let axis = |v: u8| {
            let n = v as i16 - 128;
            if n.abs() < 20 {
                0
            } else {
                (n * 80 / 128) as i8
            }
        };
        machine.set_controller(
            buttons,
            axis(self.ctrl.analog_x()),
            -axis(self.ctrl.analog_y()),
        );
    }
}

fn cursor(i: &mut usize, delta: i32, count: usize) {
    if count > 0 {
        *i = (*i as i32 + delta).rem_euclid(count as i32) as usize;
    }
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn choices(s: &mut Screen, labels: &[&str], active: usize) {
    for (i, label) in labels.iter().enumerate() {
        s.text(
            18,
            48 + i * 18,
            label,
            if active == i { SELECTED } else { TEXT },
            208,
        );
    }
}

fn draw_browser(s: &mut Screen, b: &Browser) {
    s.page("Load game", "X Open  O Up  [] Memory Stick");
    s.text(18, 33, &b.path, HELP, 444);
    s.rect(340, 40, 1, 202, PANEL);
    for col in 0..2 {
        let (x, width, bar, color) = if col == 0 {
            (18, 309, 6, TEXT)
        } else {
            (352, 116, 475, DIR)
        };
        let selected = b.selected[col];
        let first = (selected + 1).saturating_sub(ROWS);
        let len = b.names[col].len();
        for (row, entry) in b.names[col].iter().skip(first).take(ROWS).enumerate() {
            let active = b.column == col && first + row == selected;
            s.text(
                x,
                58 + row * 12,
                entry,
                if active { SELECTED } else { color },
                width,
            );
        }
        if len > ROWS {
            let h = (188 * ROWS / len).max(5);
            s.rect(bar, 52, 3, 188, PANEL);
            s.rect(bar, 52 + (188 - h) * selected / (len - 1), 3, h, INFO);
        }
    }
    if b.names[0].is_empty() {
        s.text(18, 83, "No N64 ROMs in this folder.", INFO, 310);
        s.text(18, 107, "[] Memory Stick / SELECT Roms", HELP, 310);
    }
    if !b.warning.is_empty() {
        s.text(18, 244, b.warning, SELECTED, 309);
    }
}

#[derive(Default)]
struct Settings {
    boot: BootMode,
    wide: bool,
    expanded: bool,
}

#[derive(PartialEq, Eq, Copy, Clone)]
enum Page {
    Home,
    Browser,
    Recent,
    Settings,
    About,
}

struct App {
    screen: Screen,
    pad: Pad,
    settings: Settings,
    recent: Vec<String>,
    browser: Browser,
}

impl App {
    fn diagnostics(&mut self) {
        hardware::run(&mut self.screen);
        loop {
            self.pad.poll();
            if self.pad.hit(Key::CIRCLE) {
                break;
            }
        }
    }

    fn menu(&mut self) {
        if psp::io::stat("frog-selftest.flag").is_ok() {
            self.diagnostics();
        }
        let mut page = Page::Home;
        let mut index = 0;
        let mut refresh = 0;
        loop {
            if refresh == 0 {
                let s = &mut self.screen;
                match page {
                    Page::Home => {
                        s.page("Main menu", "X Select  L Load game  R Hardware test");
                        choices(s, &MENU, index);
                        s.frog("Nintendo 64 on PSP", "Rust core  0.3");
                    }
                    Page::Browser => draw_browser(s, &self.browser),
                    Page::Recent => {
                        s.page("Recent games", "X Load  O Back");
                        if self.recent.is_empty() {
                            s.text(18, 61, "No recent games yet.", INFO, 440);
                        }
                        for (i, path) in self.recent.iter().enumerate() {
                            s.text(
                                18,
                                48 + i * 18,
                                name(path),
                                if i == index { SELECTED } else { TEXT },
                                440,
                            );
                        }
                    }
                    Page::Settings => {
                        s.page("Emulator settings", "Left/Right Change  O Back");
                        choices(s, &["Display", "RDRAM", "Boot mode"], index);
                        let ratio = if self.settings.wide { "Stretch" } else { "4:3" };
                        let size = if self.settings.expanded {
                            "8 MiB"
                        } else {
                            "4 MiB"
                        };
                        s.text(240, 48, ratio, INFO, 200);
                        s.text(240, 66, size, INFO, 200);
                        s.text(
                            240,
                            84,
                            if self.settings.boot == BootMode::Direct {
                                "Direct"
                            } else {
                                "Cartridge IPL3"
                            },
                            INFO,
                            200,
                        );
                        s.text(
                            18,
                            140,
                            "Frog Pond demo always uses direct boot.",
                            HELP,
                            438,
                        );
                        s.text(
                            18,
                            118,
                            "Applies to the next game in this session.",
                            HELP,
                            438,
                        );
                    }
                    Page::About => {
                        s.page("About FrogN64", "X / O Back");
                        s.text(18, 48, "FrogN64 Rust  0.3", SELECTED, 440);
                        for (i, line) in [
                            "Experimental VR4300 interpreter for PSP.",
                            "Direct boot, IPL3 and software framebuffers.",
                            "Use the D-pad in Frog Pond. SELECT pauses.",
                            "RSP HLE, software graphics, no audio output.",
                            "Menu adapted from FrogGBA by Prosty and contributors.",
                            "GPL v2 or later. See licenses in the application folder.",
                        ]
                        .iter()
                        .enumerate()
                        {
                            s.text(18, 80 + i * 23, line, INFO, 444);
                        }
                    }
                }
                s.present();
                refresh = 60;
            }
            let dir = self.pad.poll();
            refresh -= 1;
            let p = &self.pad;
            if dir == 0 && p.ctrl.raw().buttons.bits() == p.ctrl.raw_previous().buttons.bits() {
                continue;
            }
            refresh = 0;
            if p.hit(Key::CIRCLE) || (page == Page::About && p.confirm()) {
                if page == Page::Browser
                    && let Some(path) = self.browser.parent()
                {
                    self.browser.scan(path);
                } else {
                    page = Page::Home;
                    index = 0;
                }
                continue;
            }
            if page == Page::Home && p.hit(Key::RTRIGGER) {
                self.diagnostics();
                continue;
            }
            let mut launch = None;
            let mut mode = self.settings.boot;
            match page {
                Page::Home => {
                    cursor(&mut index, dir, MENU.len());
                    if p.hit(Key::LTRIGGER) || (p.confirm() && index == 0) {
                        self.browser.scan(self.browser.path.clone());
                        page = Page::Browser;
                    } else if p.confirm() {
                        match index {
                            1 => page = Page::Recent,
                            2 => {
                                mode = BootMode::Direct;
                                launch = Some(String::from(DEMO));
                            }
                            3 => page = Page::Settings,
                            4 => page = Page::About,
                            _ => return,
                        }
                        index = 0;
                    }
                }
                Page::Browser => {
                    let b = &mut self.browser;
                    if p.hit(Key::SQUARE) {
                        b.scan("ms0:/".into());
                    }
                    if p.hit(Key::SELECT) {
                        b.scan("Roms".into());
                    }
                    if (p.hit(Key::LEFT) || p.hit(Key::RIGHT)) && !b.names[0].is_empty() {
                        b.column ^= 1;
                    }
                    let count = b.names[b.column].len();
                    let delta = if p.hit(Key::LTRIGGER) {
                        -(ROWS as i32)
                    } else if p.hit(Key::RTRIGGER) {
                        ROWS as i32
                    } else {
                        dir
                    };
                    if delta.abs() > 1 {
                        b.selected[b.column] = (b.selected[b.column] as i32 + delta)
                            .clamp(0, count.saturating_sub(1) as i32)
                            as usize;
                    } else {
                        cursor(&mut b.selected[b.column], delta, count);
                    }
                    if p.confirm() {
                        let path = b.selected_path();
                        if b.column == 0 {
                            launch = path;
                        } else if let Some(path) = path {
                            b.scan(path);
                        } else {
                            page = Page::Home;
                            index = 0;
                        }
                    }
                }
                Page::Recent => {
                    cursor(&mut index, dir, self.recent.len());
                    if p.confirm() {
                        launch = self.recent.get(index).cloned();
                    }
                }
                Page::Settings => {
                    cursor(&mut index, dir, 3);
                    if p.hit(Key::LEFT) || p.hit(Key::RIGHT) || p.confirm() {
                        if index == 0 {
                            self.settings.wide ^= true;
                        } else if index == 1 {
                            self.settings.expanded ^= true;
                        } else {
                            self.settings.boot = match self.settings.boot {
                                BootMode::Direct => BootMode::Ipl3,
                                BootMode::Ipl3 => BootMode::Direct,
                            };
                        }
                    }
                }
                Page::About => {}
            }
            if let Some(path) = launch {
                if let Err(message) = self.play(&path, mode) {
                    let report = format!(
                        "build={}\nrom={}\nboot={mode:?}\nram_mib={}\nerror={message}\n",
                        hardware::BUILD,
                        name(&path),
                        if self.settings.expanded { 8 } else { 4 }
                    );
                    let saved = psp::io::write_bytes("frog-error.txt", report.as_bytes()).is_ok();
                    self.screen.page("FrogN64", "X / O Back");
                    self.screen.text(18, 52, name(&path), SELECTED, 440);
                    self.screen.text(18, 88, &message, INFO, 444);
                    self.screen.text(
                        18,
                        125,
                        if saved {
                            "Error saved to frog-error.txt"
                        } else {
                            "Could not save frog-error.txt"
                        },
                        HELP,
                        444,
                    );
                    self.screen.present();
                    loop {
                        self.pad.poll();
                        if self.pad.confirm() || self.pad.hit(Key::CIRCLE) {
                            break;
                        }
                    }
                }
                page = Page::Home;
                index = 0;
            }
        }
    }

    fn play(&mut self, path: &str, mode: BootMode) -> Result<(), String> {
        let size = if self.settings.expanded {
            EXPANDED_RAM_SIZE
        } else {
            RAM_SIZE
        };
        let mut ram = hardware::allocate(size)?;
        'restart: loop {
            self.screen.page("Loading game", " ");
            self.screen.frog(
                name(path),
                if mode == BootMode::Ipl3 {
                    "Starting IPL3"
                } else {
                    "Direct boot"
                },
            );
            self.screen.present();
            let rom = Rom::open(path).map_err(|_| String::from("Could not read this file."))?;
            let mut machine = Machine::boot_with_mode(rom, &mut ram, mode)
                .map_err(|e| format!("Cartridge error  {e:X?}"))?;
            self.pad.leave_menu();
            let mut first_frame = true;
            let mut presented = None;
            let mut wait_ticks = 0;
            loop {
                self.pad.poll();
                if self.pad.hit(Key::SELECT) {
                    presented = None;
                    match self.pause(name(path)) {
                        0 => self.pad.leave_menu(),
                        1 => continue 'restart,
                        _ => return Ok(()),
                    }
                }
                self.pad.sample(&mut machine);
                // Yield to the pad and display if synchronous cartridge I/O runs long.
                let start = psp::time::Instant::now();
                let idle = machine.cpu().idle_instructions();
                let mut steps = 0;
                let mut chunk = 512;
                // Idle iterations cost very little. Let them run up to one
                // nominal NTSC field without consuming the normal work budget.
                while steps < 1_562_500 {
                    let active = steps - (machine.cpu().idle_instructions() - idle) as u32;
                    if active >= BUDGET {
                        break;
                    }
                    chunk = chunk.min(BUDGET - active).min(1_562_500 - steps);
                    let before = machine.cpu().idle_instructions();
                    machine.run(chunk).map_err(|e| {
                        format!(
                            "PC {:08X}   {:X?}{}",
                            e.pc,
                            e.fault,
                            if e.delay_slot { "   delay slot" } else { "" }
                        )
                    })?;
                    steps += chunk;
                    chunk = if machine.cpu().idle_instructions() - before == u64::from(chunk) {
                        8192
                    } else {
                        512
                    };
                    if start.elapsed().as_micros() >= 16_000 {
                        break;
                    }
                }
                if let Some(frame) = machine.frame() {
                    // During long HLE frames the PSP polls its pad many times
                    // before either the DP or the VI produces a new image.
                    // Keep polling but avoid copying the same buffer each time.
                    // CPU-only framebuffers (Frog Pond) have no RSP signal.
                    let graphics = machine.rsp_stats().graphics_tasks;
                    let stamp = (graphics, machine.vi_fields());
                    if graphics != 0 && presented == Some(stamp) {
                        continue;
                    }
                    presented = Some(stamp);
                    if first_frame {
                        storage::remember(&mut self.recent, path);
                        first_frame = false;
                    }
                    self.screen.video(frame, self.settings.wide);
                    self.screen.present();
                    wait_ticks = 0;
                } else {
                    presented = None;
                    wait_ticks += 1;
                    if wait_ticks < 15 {
                        continue;
                    }
                    wait_ticks = 0;
                    self.screen.page("Waiting for video", "SELECT Pause");
                    self.screen
                        .frog(name(path), &format!("PC  {:08X}", machine.cpu().pc()));
                    self.screen.present();
                }
            }
        }
    }

    fn pause(&mut self, game: &str) -> usize {
        let mut selected = 0;
        loop {
            self.screen.page("Game paused", "X Select  O Resume");
            choices(&mut self.screen, &PAUSE, selected);
            self.screen.frog(game, "SELECT opens this menu");
            self.screen.present();
            let delta = self.pad.poll();
            cursor(&mut selected, delta, PAUSE.len());
            if self.pad.hit(Key::CIRCLE) || self.pad.hit(Key::SELECT) {
                return 0;
            }
            if self.pad.confirm() {
                return selected;
            }
        }
    }
}

fn psp_main() {
    let _ = psp::callback::setup_exit_callback();
    if benchmark::requested() {
        benchmark::run();
        // SAFETY: the probe has dropped its guest and closed the report.
        unsafe { psp::sys::sceKernelExitGame() };
        return;
    }
    psp::input::enable_analog();
    match Screen::new() {
        Ok(screen) => App {
            screen,
            pad: Pad {
                ctrl: Controller::new(),
                held: 0,
                repeat: 0,
                blocked: Key::empty(),
            },
            settings: Settings::default(),
            recent: storage::recent(),
            browser: Browser::new(),
        }
        .menu(),
        Err(e) => {
            let _ = psp::io::write_bytes(
                "frog-error.txt",
                format!("build={}\nfont={e:?}\n", hardware::BUILD).as_bytes(),
            );
            psp::dprintln!("Unable to load PSP font: {:?}", e);
            for _ in 0..240 {
                psp::display::wait_vblank_start();
            }
        }
    }
    // SAFETY: terminate only after dropping the emulator, files and screen.
    unsafe { psp::sys::sceKernelExitGame() };
}
