use libobd2_sys::status as st;
use std::fmt;

pub type Result<T, E = DiagError> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiagError {
    #[error("{0}")]
    Obd(ObdStatus),
    #[error("not connected")]
    NotConnected,
    #[error("{0} is not supported by this backend")]
    Unsupported(String),
    #[error("cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(String),
    #[error("adapter protocol error: {0}")]
    Protocol(String),
}

impl From<std::io::Error> for DiagError {
    fn from(e: std::io::Error) -> Self {
        DiagError::Io(e.to_string())
    }
}

impl From<serialport::Error> for DiagError {
    fn from(e: serialport::Error) -> Self {
        DiagError::Io(e.to_string())
    }
}

/// A libOBD2 `obd_status_t`: `response` carries the error, `timeout` a timing violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObdStatus {
    pub response: u16,
    pub timeout: u16,
}

impl ObdStatus {
    pub fn is_ok(&self) -> bool {
        self.response == st::OK && self.timeout == st::OK
    }

    pub fn into_result(self) -> Result<()> {
        if self.is_ok() {
            Ok(())
        } else {
            Err(DiagError::Obd(self))
        }
    }

    /// The ECU answered, but refused the request (negative response, or an
    /// answer for something else): it does not support it.
    pub fn is_refusal(&self) -> bool {
        matches!(self.response, st::NOT_SUPPORTED | st::ERR_COMM_ECU_RESPONSE_7F | st::SRV_NOT_SUPPORTED_BY_ECU)
    }

    /// The code worth showing: the response error, or the timeout when there is none.
    pub fn code(&self) -> u16 {
        if self.response != st::OK {
            self.response
        } else {
            self.timeout
        }
    }
}

impl From<libobd2_sys::obd_status_t> for ObdStatus {
    fn from(s: libobd2_sys::obd_status_t) -> Self {
        ObdStatus { response: s.response, timeout: s.timeout }
    }
}

impl fmt::Display for ObdStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        write!(f, "{} [0x{code:04X}]", describe(code))?;
        if self.response != st::OK && self.timeout != st::OK {
            write!(f, ", timing: {} [0x{:04X}]", describe(self.timeout), self.timeout)?;
        }
        Ok(())
    }
}

/// Human readable text for a libOBD2 status code.
pub fn describe(code: u16) -> &'static str {
    match code {
        st::OK => "ok",
        st::GENERIC_ERROR => "generic error",
        st::ERR_NULL_PTR => "missing argument (null pointer)",
        st::NOT_SUPPORTED => "not supported",
        st::ERR_TIMEOUT_MAX => "no answer in time",
        st::ERR_TIMEOUT_MIN => "answer came too early",
        st::ERR_INVALID_PARAM => "invalid parameter",
        st::SRV_NOT_SUPPORTED_BY_ECU => "not supported by the ECU (not in its supported PIDs)",
        st::ERR_NOT_INITIALIZED => "not connected (libOBD2 not initialised)",
        st::ERR_5BAUD_WRONG_SYNC_BYTE => "5-baud init: wrong sync byte",
        st::ERR_5BAUD_WRONG_INV_ADDR => "5-baud init: wrong inverted address",
        st::ERR_5BAUD_WRONG_KEYBYTES => "5-baud init: unknown key bytes",
        st::ERR_5BAUD_KB1_NOT_RECVD => "5-baud init: KB1 not received",
        st::ERR_5BAUD_KB2_NOT_RECVD => "5-baud init: KB2 not received",
        st::ERR_5BAUD_SYNC_NOT_RECVD => "5-baud init: no sync byte (ECU silent?)",
        st::ERR_5BAUD_INV_ADDR_NOT_RECVD => "5-baud init: inverted address not received",
        st::ERR_CONN_TIMER_INIT_FAILED => "timer init failed",
        st::ERR_CONN_TRANS_INIT_FAILED => "line init failed (port not available?)",
        st::ERR_PROTOCOL_NOT_FOUND => "no supported protocol answered",
        st::ERR_COMM_P2_TIMEOUT_MAX_TESTER_ECU => "ECU did not answer in time (P2 max)",
        st::ERR_COMM_P2_TIMEOUT_MIN_TESTER_ECU => "ECU answered too early (P2 min)",
        st::ERR_COMM_P3_TIMEOUT_MAX_ECU_TESTER => "P3 max exceeded",
        st::ERR_COMM_P3_TIMEOUT_MIN_ECU_TESTER => "P3 min violated",
        st::ERR_COMM_FMT_BYTE_NOT_RECVD => "format byte not received",
        st::ERR_COMM_TRGT_BYTE_NOT_RECVD => "target byte not received",
        st::ERR_COMM_SRC_BYTE_NOT_RECVD => "source byte not received",
        st::ERR_COMM_LEN_BYTE_NOT_RECVD => "length byte not received",
        st::ERR_COMM_DATA_BYTE_NOT_RECVD => "frame cut short (data byte missing)",
        st::ERR_COMM_CS_BYTE_NOT_RECVD => "checksum byte not received",
        st::ERR_COMM_SEND_MSG_FAILED => "sending the request failed",
        st::ERR_COMM_RECV_MSG_FAILED => "malformed response frame",
        st::ERR_COMM_ECU_CONNECTION_CLSD => "connection closed by the ECU",
        st::ERR_COMM_ECU_RESPONSE_7F => "ECU sent a negative response ($7F)",
        st::RECV_NOT_READY => "nothing received yet",
        st::ERR_UART_PARITY => "UART parity error",
        st::ERR_UART_FRAMING => "UART framing error",
        st::ERR_UART_OVERRUN => "UART overrun",
        st::ERR_UART_NOISE => "UART noise error",
        st::ERR_TMR_START_FAILED => "timer start failed",
        st::ERR_TMR_STOP_FAILED => "timer stop failed",
        st::ERR_APP_TOO_MANY_MSGS => "ECU announced more messages than fit",
        st::ERR_APP_SHORT_MSG => "answer is missing data bytes",
        _ => "unknown libOBD2 status",
    }
}
