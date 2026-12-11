//! Raw bindings to libOBD2 and its ECU simulator. Use `diag-core` for a safe API.
#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case, dead_code)]
#![allow(clippy::all)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// Status codes from `include/statusRetCodes.h`. They are built with a
/// function-like macro, which bindgen cannot evaluate, so they are mirrored here.
pub mod status {
    const fn make(module: u16, code: u16) -> u16 {
        (module << 8) | (code & 0xFF)
    }
    pub const OK: u16 = 0;

    pub const GENERIC_ERROR: u16 = make(1, 1);
    pub const ERR_NULL_PTR: u16 = make(1, 2);
    pub const NOT_SUPPORTED: u16 = make(1, 3);
    pub const ERR_TIMEOUT_MAX: u16 = make(1, 4);
    pub const ERR_TIMEOUT_MIN: u16 = make(1, 5);
    pub const ERR_INVALID_PARAM: u16 = make(1, 6);
    pub const SRV_NOT_SUPPORTED_BY_ECU: u16 = make(1, 7);
    pub const ERR_NOT_INITIALIZED: u16 = make(1, 8);

    pub const ERR_5BAUD_WRONG_SYNC_BYTE: u16 = make(2, 1);
    pub const ERR_5BAUD_WRONG_INV_ADDR: u16 = make(2, 2);
    pub const ERR_5BAUD_WRONG_KEYBYTES: u16 = make(2, 3);
    pub const ERR_5BAUD_KB1_NOT_RECVD: u16 = make(2, 4);
    pub const ERR_5BAUD_KB2_NOT_RECVD: u16 = make(2, 5);
    pub const ERR_5BAUD_SYNC_NOT_RECVD: u16 = make(2, 6);
    pub const ERR_5BAUD_INV_ADDR_NOT_RECVD: u16 = make(2, 7);
    pub const ERR_CONN_TIMER_INIT_FAILED: u16 = make(2, 8);
    pub const ERR_CONN_TRANS_INIT_FAILED: u16 = make(2, 9);
    pub const ERR_PROTOCOL_NOT_FOUND: u16 = make(2, 10);

    pub const ERR_COMM_P2_TIMEOUT_MAX_TESTER_ECU: u16 = make(3, 1);
    pub const ERR_COMM_P2_TIMEOUT_MIN_TESTER_ECU: u16 = make(3, 2);
    pub const ERR_COMM_P3_TIMEOUT_MAX_ECU_TESTER: u16 = make(3, 3);
    pub const ERR_COMM_P3_TIMEOUT_MIN_ECU_TESTER: u16 = make(3, 4);
    pub const ERR_COMM_FMT_BYTE_NOT_RECVD: u16 = make(3, 5);
    pub const ERR_COMM_TRGT_BYTE_NOT_RECVD: u16 = make(3, 6);
    pub const ERR_COMM_SRC_BYTE_NOT_RECVD: u16 = make(3, 7);
    pub const ERR_COMM_LEN_BYTE_NOT_RECVD: u16 = make(3, 8);
    pub const ERR_COMM_DATA_BYTE_NOT_RECVD: u16 = make(3, 9);
    pub const ERR_COMM_CS_BYTE_NOT_RECVD: u16 = make(3, 10);
    pub const ERR_COMM_SEND_MSG_FAILED: u16 = make(3, 11);
    pub const ERR_COMM_RECV_MSG_FAILED: u16 = make(3, 12);
    pub const ERR_COMM_ECU_CONNECTION_CLSD: u16 = make(3, 13);
    pub const ERR_COMM_ECU_RESPONSE_7F: u16 = make(3, 14);

    pub const RECV_NOT_READY: u16 = make(4, 1);
    pub const ERR_UART_PARITY: u16 = make(4, 2);
    pub const ERR_UART_FRAMING: u16 = make(4, 3);
    pub const ERR_UART_OVERRUN: u16 = make(4, 4);
    pub const ERR_UART_NOISE: u16 = make(4, 5);

    pub const ERR_TMR_START_FAILED: u16 = make(5, 1);
    pub const ERR_TMR_STOP_FAILED: u16 = make(5, 2);

    pub const ERR_APP_TOO_MANY_MSGS: u16 = make(6, 1);
    pub const ERR_APP_SHORT_MSG: u16 = make(6, 2);
}
