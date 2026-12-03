//! `apm`: performance mode and configuration (always "docked" boost-free).

use super::{Ctx, Reply, Service, unknown};
use crate::ipc::Request;

/// PerformanceConfiguration "Cpu1020MHz_Gpu768MHz_Emc1600MHz" (docked default).
const DEFAULT_CONFIG: u32 = 0x0002_0001;

pub struct Apm;

impl Service for Apm {
    fn name(&self) -> &str {
        "apm"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // OpenSession
            0 => Reply::ok().move_service(Box::new(ApmSession { config: DEFAULT_CONFIG })),
            // GetPerformanceMode -> 1 (boost/docked) or 0 (handheld)
            1 => Reply::ok().u32(!crate::graphics::handheld() as u32),
            // IsCpuOverclockEnabled
            6 => Reply::ok().u32(0),
            c => unknown(ctx, "apm", c),
        }
    }
}

struct ApmSession {
    config: u32,
}

impl Service for ApmSession {
    fn name(&self) -> &str {
        "apm ISession"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // SetPerformanceConfiguration(mode, config)
            0 => {
                self.config = req.arg_u32(4);
                Reply::ok()
            }
            // GetPerformanceConfiguration(mode) -> config
            1 => Reply::ok().u32(self.config),
            // SetCpuOverclockEnabled
            2 => Reply::ok(),
            c => unknown(ctx, "apm ISession", c),
        }
    }
}
