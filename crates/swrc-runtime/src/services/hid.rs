//! `hid`: applet resource and the input shared memory. The runtime writes
//! controller samples into it (see `input.rs`).

use super::{Ctx, Reply, Service, System, unknown};
use crate::ipc::Request;
use crate::kernel::{Event, Object, SharedMemory};
use std::sync::Arc;

pub const SHMEM_SIZE: u64 = 0x40000;

pub struct Hid {
    sys: Arc<System>,
    style_set: u32,
    hold_type: u64,
}

impl Hid {
    pub fn new(sys: Arc<System>) -> Self {
        Hid {
            sys,
            style_set: 0,
            hold_type: 0,
        }
    }
}

impl Service for Hid {
    fn name(&self) -> &str {
        "hid"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateAppletResource(aruid, pid)
            0 => Reply::ok().move_service(Box::new(AppletResource { sys: self.sys.clone() })),
            // Activate*/Start*/Stop*/Set* commands that only change state.
            1 | 11 | 21 | 31 | 32 | 40 | 51 | 55 | 66 | 67 | 68 | 69 | 70 | 71 | 72 | 73 | 74 | 75 | 76 | 77 | 78 | 79 | 80 | 81 | 83 | 84 | 85 | 86 | 87
            | 91 | 102 | 103 | 104 | 107 | 108 | 109 | 122 | 123 | 124 | 125 | 126 | 127 | 128 | 129 | 130 | 131 | 132 | 133 | 134 | 136 | 201 | 206 | 208
            | 209 | 210 | 212 | 1000 => Reply::ok(),
            // SetSupportedNpadStyleSet / GetSupportedNpadStyleSet
            100 => {
                self.style_set = req.arg_u32(0);
                Reply::ok()
            }
            101 => Reply::ok().u32(self.style_set),
            // AcquireNpadStyleSetUpdateEventHandle
            106 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::default())));
                r
            }
            // SetNpadJoyHoldType / GetNpadJoyHoldType
            120 => {
                self.hold_type = req.arg_u64(0);
                Reply::ok()
            }
            121 => Reply::ok().u64(self.hold_type),
            // IsSixAxisSensorAtRest / IsSixAxisSensorFusionEnabled -> bool
            82 | 65 => Reply::ok().u32(1),
            // GetVibrationDeviceInfo -> {u32 type, u32 position}
            200 => Reply::ok().u32(0).u32(0),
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
