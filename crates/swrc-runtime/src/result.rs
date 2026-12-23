//! Horizon result codes: `module | (description << 9)`.

pub type KResult<T> = Result<T, u32>;

pub const SUCCESS: u32 = 0;

const fn kernel(desc: u32) -> u32 {
    1 | (desc << 9)
}
pub const NOT_IMPLEMENTED: u32 = kernel(33);
pub const INVALID_SIZE: u32 = kernel(101);
pub const INVALID_ADDRESS: u32 = kernel(102);
pub const OUT_OF_RESOURCE: u32 = kernel(103);
pub const OUT_OF_MEMORY: u32 = kernel(104);
pub const OUT_OF_HANDLES: u32 = kernel(105);
pub const INVALID_CURRENT_MEMORY: u32 = kernel(106);
pub const INVALID_NEW_MEMORY_PERMISSION: u32 = kernel(108);
pub const INVALID_MEMORY_REGION: u32 = kernel(110);
pub const INVALID_HANDLE: u32 = kernel(114);
pub const INVALID_POINTER: u32 = kernel(115);
pub const TIMED_OUT: u32 = kernel(117);
pub const CANCELLED: u32 = kernel(118);
pub const OUT_OF_RANGE: u32 = kernel(119);
pub const INVALID_ENUM_VALUE: u32 = kernel(120);
pub const NOT_FOUND: u32 = kernel(121);
pub const BUSY: u32 = kernel(122);
pub const SESSION_CLOSED: u32 = kernel(123);
pub const INVALID_STATE: u32 = kernel(125);
pub const LIMIT_REACHED: u32 = kernel(132);

const fn sm(desc: u32) -> u32 {
    21 | (desc << 9)
}
pub const SM_INVALID_SERVICE_NAME: u32 = sm(6);
pub const SM_NOT_REGISTERED: u32 = sm(7);
pub const SM_NOT_ALLOWED: u32 = sm(8);

const fn sf(desc: u32) -> u32 {
    10 | (desc << 9)
}
/// CMIF: unknown command id.
pub const SF_UNKNOWN_COMMAND: u32 = sf(221);
pub const SF_INVALID_HEADER: u32 = sf(202);
pub const SF_TARGET_NOT_FOUND: u32 = sf(261);

#[cfg(test)]
mod tests {
    #[test]
    fn known_values() {
        assert_eq!(super::INVALID_SIZE, 0xCA01);
        assert_eq!(super::INVALID_HANDLE, 0xE401);
        assert_eq!(super::TIMED_OUT, 0xEA01);
        assert_eq!(super::SM_NOT_REGISTERED, 0xE15);
        assert_eq!(super::SF_UNKNOWN_COMMAND, 0x1BA0A);
    }
}
