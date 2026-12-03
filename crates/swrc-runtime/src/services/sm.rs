//! `sm:` service manager (CMIF and TIPC, switchbrew "Services_API").

use super::{Ctx, Reply, Service, Stub, service_name, unknown};
use crate::ipc::Request;
use crate::result;

pub struct Sm {
    pub initialized: bool,
}

impl Service for Sm {
    fn name(&self) -> &str {
        "sm:"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // RegisterClient / Initialize (pid descriptor + reserved u64)
            0 => {
                self.initialized = true;
                Reply::ok()
            }
            // GetServiceHandle(name: u64) -> move handle
            1 => {
                let name = service_name(req.arg_u64(0));
                if name.is_empty() {
                    return Reply::err(result::SM_INVALID_SERVICE_NAME);
                }
                match ctx.registry.open(&name) {
                    Some(s) => {
                        // Some titles reopen a service every frame: log each name once.
                        static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
                        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                        let first = !seen.contains(&name);
                        if first {
                            seen.push(name.clone());
                        }
                        if first || ctx.trace {
                            ctx.log.push(format!("[swrc] sm: opened {name}"));
                        }
                        Reply::ok().move_service(s)
                    }
                    None if ctx.lenient => {
                        ctx.log.push(format!("[swrc] sm: {name} is not emulated; handing out a stub"));
                        Reply::ok().move_service(Box::new(Stub(name)))
                    }
                    None => {
                        ctx.log.push(format!("[swrc] sm: service {name} is not emulated"));
                        Reply::err(result::SM_NOT_REGISTERED)
                    }
                }
            }
            // RegisterService / UnregisterService: homebrew servers are not supported.
            2 | 3 => Reply::err(result::SM_NOT_ALLOWED),
            // DetachClient
            4 => Reply::ok(),
            c => unknown(ctx, "sm:", c),
        }
    }
}
