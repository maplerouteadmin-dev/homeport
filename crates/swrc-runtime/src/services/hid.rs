//! `hid`: applet resource and the input shared memory. The runtime writes
//! controller samples into it (see `input.rs`).

use super::{Ctx, Reply, Service, System, unknown};
use crate::input;
use crate::ipc::Request;
use crate::kernel::{Event, Object, SharedMemory};
use std::sync::Arc;

pub const SHMEM_SIZE: u64 = 0x40000;

pub struct Hid {
    sys: Arc<System>,
}

impl Hid {
    pub fn new(sys: Arc<System>) -> Self {
        Hid { sys }
    }
}

impl Service for Hid {
    fn name(&self) -> &str {
        "hid"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        if crate::env_flag!("SWRC_HIDLOG") {
            eprintln!("[hid] cmd {} args {:02x?}", req.cmd, &req.args[..req.args.len().min(24)]);
        }
        match req.cmd {
            // CreateAppletResource(aruid, pid)
            0 => Reply::ok().move_service(Box::new(AppletResource { sys: self.sys.clone() })),
            // Activate*/Start*/Stop*/Set* commands that only change state.
            1 | 11 | 21 | 31 | 32 | 40 | 51 | 55 | 66 | 67 | 68 | 69 | 70 | 71 | 72 | 73 | 74 | 75 | 76 | 77 | 78 | 79 | 80 | 81 | 83 | 84 | 85 | 86 | 87
            | 91 | 103 | 104 | 109 | 122 | 123 | 124 | 125 | 126 | 127 | 128 | 129 | 131 | 132 | 134 | 136 | 201 | 206 | 208 | 209 | 210 | 212 | 1000 => {
                Reply::ok()
            }
            // SetSupportedNpadStyleSet / GetSupportedNpadStyleSet
            // (the writer in input.rs presents each player in a style the
            // game supports)
            100 => {
                let styles = req.arg_u32(0);
                eprintln!("[hid] supported npad styles {styles:#x}");
                input::npad_config().style_set = Some(styles);
                Reply::ok()
            }
            101 => Reply::ok().u32(input::npad_config().style_set.unwrap_or(0)),
            // SetSupportedNpadIdType(buffer of u32 ids)
            102 => {
                let ids: Vec<u32> = req
                    .in_buffer(0)
                    .and_then(|b| ctx.mem.read_vec(b.addr, (b.size as usize).min(0x40)).ok())
                    .map(|v| v.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect())
                    .unwrap_or_default();
                eprintln!("[hid] supported npad ids {ids:x?}");
                input::npad_config().ids = Some(ids);
                Reply::ok()
            }
            // AcquireNpadStyleSetUpdateEventHandle(u32 id, aruid, u64): the
            // entry's event, signalled now if the controller is already
            // there (as a console does).
            106 => {
                let cfg = input::npad_config();
                let ev = match input::npad_entry(req.arg_u32(0)) {
                    Some(i) => {
                        if cfg.connected[i] {
                            input::signal_style(&cfg.events[i]);
                        }
                        cfg.events[i].clone()
                    }
                    None => Arc::new(Event::default()),
                };
                let mut r = Reply::ok();
                r.copy.push(Object::Event(ev));
                r
            }
            // SetNpadJoyAssignmentModeSingleWithDestination(id, device) ->
            // (bool assigned elsewhere, u32 id): never split here.
            133 => Reply::ok().u32(0).u32(req.arg_u32(0)),
            // DisconnectNpad(u32 id, aruid): the controller goes away until
            // it presses a button (party play's "press L and R"; a title
            // screen's "press any button", which disconnects them all,
            // handheld included, Link's Awakening).
            107 => {
                let id = req.arg_u32(0);
                if crate::env_flag!("SWRC_HIDLOG") {
                    eprintln!("[hid] the game disconnects npad {id:#x}");
                }
                if let Some(i) = input::npad_entry(id).filter(|i| *i <= input::HANDHELD_INDEX as usize)
                    && !crate::env_flag!("SWRC_NPAD_KEEP")
                {
                    input::npad_config().dropped[i] = true;
                }
                Reply::ok()
            }
            // SwapNpadAssignment(u32 id, u32 id, aruid): the two controllers
            // change places.
            130 => {
                let (a, b) = (req.arg_u32(0), req.arg_u32(4));
                eprintln!("[hid] the game swaps the controllers of npads {a:#x} and {b:#x}");
                if let (Some(a), Some(b)) = (input::npad_entry(a), input::npad_entry(b))
                    && a < input::MAX_PLAYERS
                    && b < input::MAX_PLAYERS
                {
                    let mut cfg = input::npad_config();
                    for e in cfg.entry_of.iter_mut() {
                        if *e == a {
                            *e = b;
                        } else if *e == b {
                            *e = a;
                        }
                    }
                }
                Reply::ok()
            }
            // GetPlayerLedPattern(u32 id) -> u64
            108 => Reply::ok().u64(input::led_pattern(req.arg_u32(0))),
            // SetNpadJoyHoldType / GetNpadJoyHoldType
            // (aruid first, then the hold type: 0 vertical, 1 horizontal)
            120 => {
                input::npad_config().hold_type = req.arg_u64(8);
                Reply::ok()
            }
            121 => Reply::ok().u64(input::npad_config().hold_type),
            // IsSixAxisSensorAtRest / IsSixAxisSensorFusionEnabled -> bool
            82 | 65 => Reply::ok().u32(1),
            // GetVibrationDeviceInfo -> {u32 type, u32 position}
            200 => Reply::ok().u32(0).u32(0),
            // GetActualVibrationValue(handle, aruid) -> VibrationValue
            // (four floats: low and high band amplitude and frequency). At
            // rest: no amplitude, the bands' default 160 and 320 Hz. Mario
            // Kart 8 Deluxe asks every frame.
            202 => {
                let mut v = [0u8; 0x10];
                v[4..8].copy_from_slice(&160f32.to_le_bytes());
                v[12..16].copy_from_slice(&320f32.to_le_bytes());
                Reply::ok().with_data(&v)
            }
            // CreateActiveVibrationDeviceList
            203 => Reply::ok().move_service(Box::new(VibrationList)),
            // GetActualVibrationValue -> 0x10 bytes
            205 => Reply::ok().with_data(&[0u8; 0x10]),
            // IsVibrationPermitted
            211 => Reply::ok().u32(1),
            c => unknown(ctx, "hid", c),
        }
    }
}

struct AppletResource {
    sys: Arc<System>,
}

impl Service for AppletResource {
    fn name(&self) -> &str {
        "IAppletResource"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => {
                let shm = Arc::new(std::sync::Mutex::new(SharedMemory {
                    size: SHMEM_SIZE,
                    mapped_at: None,
                    init: Vec::new(),
                }));
                *self.sys.hid_shmem.lock().unwrap_or_else(|e| e.into_inner()) = Some(shm.clone());
                let mut r = Reply::ok();
                r.copy.push(Object::SharedMemory(shm));
                r
            }
            c => unknown(ctx, "IAppletResource", c),
        }
    }
}

struct VibrationList;

impl Service for VibrationList {
    fn name(&self) -> &str {
        "IActiveVibrationDeviceList"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => Reply::ok(),
            c => unknown(ctx, "IActiveVibrationDeviceList", c),
        }
    }
}
