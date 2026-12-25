//! The serial line-control register rules, and the bits `serial.h` defines.
//!
//! Maps `ComPort/serial.h`'s encodings plus the decode/encode half of
//! `QueueProcessGetLineControl` / `QueueProcessSetLineControl`
//! (`ComPort/queue.cpp:946-1208`). The rules live here, out of the IOCTL bodies,
//! because they are pure: the M4 definition of done unit-tests the whole
//! stop-bit/parity/word-length matrix, and a rule buried in an `unsafe fn` that
//! needs a live device to run cannot be.
//!
//! **Two behaviours here are deliberately the C++'s, not the ideal ones**, because
//! PLAN.md §5 says parity first:
//!
//! 1. A rejected `SET_LINE_CONTROL` **still rewrites the register**. The C++ runs
//!    its compare-exchange loop unconditionally after the three decode switches
//!    (`queue.cpp:1177-1205`), so a request rejected for its stop bits clears the
//!    data and parity bits that were already there. [`apply_line_control`] returns
//!    that register value next to the error status, and the IOCTL stores it.
//! 2. The stop-bit and parity decodes fall through to zero rather than to an error
//!    when the register holds a combination the encoder never produces
//!    (`queue.cpp:971-1029`).
//!
//! # Why the `SERIAL_*` bit constants are written out here
//!
//! `inc/htsvsp.h` and the IOCTL codes come from bindgen (`htsvsp-abi`, D4). The
//! `SERIAL_*` register bits in `ComPort/serial.h` are object-like macros cast to
//! `UCHAR` (`#define SERIAL_5_DATA ((UCHAR)0x00)`), which bindgen does not
//! evaluate, so they arrive as nothing at all — only the plain enumerators
//! (`STOP_BIT_1`, `NO_PARITY`, …) and `SERIAL_LCR_BREAK` come through. PLAN.md
//! §2.2's own mapping says so: `ComPort/serial.h` → `src/serial.rs`, "register bits
//! kept". The constants below are therefore hand-written, and
//! [`tests::the_lcr_encodings_are_the_headers`] pins every one of them against the
//! generated value where the header is also exposed that way.

use htsvsp_abi::{
    EVEN_PARITY, MARK_PARITY, NO_PARITY, ODD_PARITY, SERIAL_LINE_CONTROL, SPACE_PARITY, STOP_BIT_1,
    STOP_BITS_1_5, STOP_BITS_2,
};
use htsvsp_wdf::nt::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS, nt_success};

/// `SERIAL_LCR_BREAK` — `ComPort/serial.h:24`.
pub const SERIAL_LCR_BREAK: u32 = 0x40;
/// `SERIAL_5_DATA` — `ComPort/serial.h:29`.
pub const SERIAL_5_DATA: u32 = 0x00;
/// `SERIAL_6_DATA`.
pub const SERIAL_6_DATA: u32 = 0x01;
/// `SERIAL_7_DATA`.
pub const SERIAL_7_DATA: u32 = 0x02;
/// `SERIAL_8_DATA`.
pub const SERIAL_8_DATA: u32 = 0x03;
/// `SERIAL_DATA_MASK`.
pub const SERIAL_DATA_MASK: u32 = 0x03;
/// `SERIAL_1_STOP`.
pub const SERIAL_1_STOP: u32 = 0x00;
/// `SERIAL_1_5_STOP` — 1.5 stop bits, valid only at 5 data bits.
pub const SERIAL_1_5_STOP: u32 = 0x04;
/// `SERIAL_2_STOP` — the same bit as [`SERIAL_1_5_STOP`]; which one it means is
/// decided by the word length. The C++ relies on that overlap, and so does the
/// decode.
pub const SERIAL_2_STOP: u32 = 0x04;
/// `SERIAL_STOP_MASK`.
pub const SERIAL_STOP_MASK: u32 = 0x04;
/// `SERIAL_NONE_PARITY`.
pub const SERIAL_NONE_PARITY: u32 = 0x00;
/// `SERIAL_ODD_PARITY`.
pub const SERIAL_ODD_PARITY: u32 = 0x08;
/// `SERIAL_EVEN_PARITY`.
pub const SERIAL_EVEN_PARITY: u32 = 0x18;
/// `SERIAL_MARK_PARITY`.
pub const SERIAL_MARK_PARITY: u32 = 0x28;
/// `SERIAL_SPACE_PARITY`.
pub const SERIAL_SPACE_PARITY: u32 = 0x38;
/// `SERIAL_PARITY_MASK`.
pub const SERIAL_PARITY_MASK: u32 = 0x38;

/// `SERIAL_CTS_STATE | SERIAL_DSR_STATE | SERIAL_DCD_STATE` — the constant
/// `IOCTL_SERIAL_GET_MODEMSTATUS` answer (`queue.cpp:23-28`, `:524`). It never
/// reflects reality, and that is preserved (it is not on the quirk list, because
/// the C++ simply hardcodes it).
pub const MODEM_STATUS: u32 = 0x10 | 0x20 | 0x80;

/// The whole `SET_LINE_CONTROL` decision: what to store, and what to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineControlUpdate {
    /// What `SET_LINE_CONTROL` must return.
    pub status: i32,
    /// What the line-control register must hold afterwards — on **both** paths,
    /// because the C++ writes it whether or not the request was accepted.
    pub register: u32,
    /// The valid data mask to store, when the word length was encodable.
    pub valid_data_mask: Option<u8>,
}

/// `QueueProcessSetLineControl`'s decode (`queue.cpp:1041`).
///
/// `current` is the register's present value: only its break bit survives, exactly
/// as `(lineControlSnapshot & SERIAL_LCR_BREAK)` does in the C++.
#[must_use]
pub fn apply_line_control(current: u32, requested: &SERIAL_LINE_CONTROL) -> LineControlUpdate {
    let mut status = STATUS_SUCCESS;
    let mut data = 0u32;
    let mut valid_data_mask = None;

    // Bits 0-1: the word length, which also selects the valid data mask.
    match u32::from(requested.WordLength) {
        5 => {
            data = SERIAL_5_DATA;
            valid_data_mask = Some(0x1f);
        }
        6 => {
            data = SERIAL_6_DATA;
            valid_data_mask = Some(0x3f);
        }
        7 => {
            data = SERIAL_7_DATA;
            valid_data_mask = Some(0x7f);
        }
        8 => {
            data = SERIAL_8_DATA;
            valid_data_mask = Some(0xff);
        }
        _ => status = STATUS_INVALID_PARAMETER,
    }

    // Bit 2: the stop bits, which are only encodable in combination with a word
    // length: 1.5 stops exist only at 5 data bits, 2 stops never at 5.
    let mut stop = 0u32;
    if nt_success(status) {
        match u32::from(requested.StopBits) {
            x if x == STOP_BIT_1 => stop = SERIAL_1_STOP,
            x if x == STOP_BITS_1_5 => {
                if data == SERIAL_5_DATA {
                    stop = SERIAL_1_5_STOP;
                } else {
                    status = STATUS_INVALID_PARAMETER;
                }
            }
            x if x == STOP_BITS_2 => {
                if data == SERIAL_5_DATA {
                    status = STATUS_INVALID_PARAMETER;
                } else {
                    stop = SERIAL_2_STOP;
                }
            }
            _ => status = STATUS_INVALID_PARAMETER,
        }
    }

    // Bits 3-5: parity.
    let mut parity = 0u32;
    if nt_success(status) {
        match u32::from(requested.Parity) {
            x if x == NO_PARITY => parity = SERIAL_NONE_PARITY,
            x if x == EVEN_PARITY => parity = SERIAL_EVEN_PARITY,
            x if x == ODD_PARITY => parity = SERIAL_ODD_PARITY,
            x if x == SPACE_PARITY => parity = SERIAL_SPACE_PARITY,
            x if x == MARK_PARITY => parity = SERIAL_MARK_PARITY,
            _ => status = STATUS_INVALID_PARAMETER,
        }
    }

    LineControlUpdate {
        status,
        register: (current & SERIAL_LCR_BREAK) | data | parity | stop,
        valid_data_mask,
    }
}

/// `QueueProcessGetLineControl`'s decode (`queue.cpp:946`).
#[must_use]
pub fn decode_line_control(register: u32) -> SERIAL_LINE_CONTROL {
    let mut line_control = SERIAL_LINE_CONTROL {
        StopBits: STOP_BIT_1 as u8,
        Parity: NO_PARITY as u8,
        WordLength: 0,
    };

    // The data mask has four values and all four are encodable, so this decode is
    // total; the parity and stop-bit decodes are not (below).
    line_control.WordLength = match register & SERIAL_DATA_MASK {
        x if x == SERIAL_5_DATA => 5,
        x if x == SERIAL_6_DATA => 6,
        x if x == SERIAL_7_DATA => 7,
        _ => 8,
    };

    line_control.Parity = match register & SERIAL_PARITY_MASK {
        x if x == SERIAL_NONE_PARITY => NO_PARITY as u8,
        x if x == SERIAL_ODD_PARITY => ODD_PARITY as u8,
        x if x == SERIAL_EVEN_PARITY => EVEN_PARITY as u8,
        x if x == SERIAL_MARK_PARITY => MARK_PARITY as u8,
        x if x == SERIAL_SPACE_PARITY => SPACE_PARITY as u8,
        // A pattern the encoder never produces: the C++ leaves the zero it started
        // with rather than failing.
        _ => NO_PARITY as u8,
    };

    line_control.StopBits = if register & SERIAL_STOP_MASK != 0 {
        if line_control.WordLength == 5 {
            STOP_BITS_1_5 as u8
        } else {
            STOP_BITS_2 as u8
        }
    } else {
        STOP_BIT_1 as u8
    };

    line_control
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(stop_bits: u32, parity: u32, word_length: u32) -> SERIAL_LINE_CONTROL {
        SERIAL_LINE_CONTROL {
            StopBits: stop_bits as u8,
            Parity: parity as u8,
            WordLength: word_length as u8,
        }
    }

    /// The hand-written bit constants against the header: the ones bindgen *does*
    /// export must agree exactly, and the ones it drops are pinned to the values
    /// quoted from `ComPort/serial.h`.
    #[test]
    fn the_lcr_encodings_are_the_headers() {
        assert_eq!(SERIAL_LCR_BREAK, htsvsp_abi::SERIAL_LCR_BREAK);
        assert_eq!(STOP_BIT_1, 0);
        assert_eq!(STOP_BITS_1_5, 1);
        assert_eq!(STOP_BITS_2, 2);
        assert_eq!(NO_PARITY, 0);
        assert_eq!(SPACE_PARITY, 4);

        // serial.h:29-47, quoted: the LCR bit patterns.
        assert_eq!(
            [
                SERIAL_5_DATA,
                SERIAL_6_DATA,
                SERIAL_7_DATA,
                SERIAL_8_DATA,
                SERIAL_DATA_MASK
            ],
            [0x00, 0x01, 0x02, 0x03, 0x03]
        );
        assert_eq!(
            [
                SERIAL_1_STOP,
                SERIAL_1_5_STOP,
                SERIAL_2_STOP,
                SERIAL_STOP_MASK
            ],
            [0x00, 0x04, 0x04, 0x04]
        );
        assert_eq!(
            [
                SERIAL_NONE_PARITY,
                SERIAL_ODD_PARITY,
                SERIAL_EVEN_PARITY,
                SERIAL_MARK_PARITY,
                SERIAL_SPACE_PARITY,
                SERIAL_PARITY_MASK
            ],
            [0x00, 0x08, 0x18, 0x28, 0x38, 0x38]
        );

        // The masks must cover their fields and nothing else.
        assert_eq!(SERIAL_DATA_MASK, SERIAL_5_DATA | SERIAL_8_DATA);
        assert_eq!(SERIAL_STOP_MASK, SERIAL_1_5_STOP);
        assert_eq!(
            SERIAL_PARITY_MASK,
            SERIAL_ODD_PARITY | SERIAL_EVEN_PARITY | SERIAL_MARK_PARITY | SERIAL_SPACE_PARITY
        );
        assert_eq!(SERIAL_LCR_BREAK & SERIAL_PARITY_MASK, 0);
    }

    /// The M4 definition of done's matrix: every stop-bit × parity × word-length
    /// combination an application can ask for, 3 × 5 × 4 = 60 rows, each asserted
    /// for accept/reject and, when accepted, for a decode that returns what was
    /// asked for.
    #[test]
    fn the_whole_stop_bit_parity_word_length_matrix_behaves_like_the_cpp() {
        let mut accepted = 0;
        for stop_bits in [STOP_BIT_1, STOP_BITS_1_5, STOP_BITS_2] {
            for parity in [
                NO_PARITY,
                ODD_PARITY,
                EVEN_PARITY,
                MARK_PARITY,
                SPACE_PARITY,
            ] {
                for word_length in [5u32, 6, 7, 8] {
                    let requested = control(stop_bits, parity, word_length);

                    // 1.5 stops only at 5 data bits, and 2 stops never at 5.
                    let expected_accept = match stop_bits {
                        STOP_BITS_1_5 => word_length == 5,
                        STOP_BITS_2 => word_length != 5,
                        _ => true,
                    };

                    let update = apply_line_control(0, &requested);
                    let label = format!("{stop_bits}/{parity}/{word_length}");

                    if expected_accept {
                        assert_eq!(update.status, STATUS_SUCCESS, "rejected {label}");
                        assert!(
                            update.valid_data_mask.is_some(),
                            "no valid data mask for {label}"
                        );
                        let decoded = decode_line_control(update.register);
                        assert_eq!(
                            (decoded.StopBits, decoded.Parity, decoded.WordLength),
                            (requested.StopBits, requested.Parity, requested.WordLength),
                            "round trip failed for {label}"
                        );
                        accepted += 1;
                    } else {
                        assert_eq!(
                            update.status, STATUS_INVALID_PARAMETER,
                            "accepted {label}, which is not encodable"
                        );
                        // The register is rewritten anyway. Nothing had a break bit
                        // here, so what is left is only the fields that decoded
                        // before the failure.
                        assert_eq!(update.register & SERIAL_LCR_BREAK, 0, "{label}");
                    }
                }
            }
        }
        // 60 rows, of which 20 are unencodable: 2 stops at each of the 5 parities
        // and 5 data bits, and 1.5 stops at each parity and each of 6/7/8 data bits.
        assert_eq!(accepted, 40, "accepted row count");
    }

    #[test]
    fn a_reject_still_rewrites_the_register_including_the_break_bit() {
        // Break set, 8 bits, even parity, 1 stop: a request for 4 data bits is
        // rejected, and the register becomes break | nothing else - the C++ result
        // of OR-ing the (zero) decoded fields into `snapshot & SERIAL_LCR_BREAK`.
        let current = SERIAL_LCR_BREAK | SERIAL_8_DATA | SERIAL_EVEN_PARITY;
        let update = apply_line_control(current, &control(STOP_BIT_1, NO_PARITY, 4));
        assert_eq!(update.status, STATUS_INVALID_PARAMETER);
        assert_eq!(update.register, SERIAL_LCR_BREAK);
        assert_eq!(update.valid_data_mask, None);

        // Accepted: break survives, the three fields are replaced.
        let update = apply_line_control(current, &control(STOP_BITS_2, ODD_PARITY, 7));
        assert_eq!(update.status, STATUS_SUCCESS);
        assert_eq!(
            update.register,
            SERIAL_LCR_BREAK | SERIAL_7_DATA | SERIAL_ODD_PARITY | SERIAL_2_STOP
        );
        assert_eq!(update.valid_data_mask, Some(0x7f));
    }

    #[test]
    fn a_valid_word_length_keeps_its_data_mask_even_when_the_stop_bits_are_rejected() {
        // The C++ calls SetValidDataMask inside the word-length switch, before the
        // stop-bit check, so the mask is stored either way.
        let update = apply_line_control(0, &control(STOP_BITS_1_5, NO_PARITY, 8));
        assert_eq!(update.status, STATUS_INVALID_PARAMETER);
        assert_eq!(update.valid_data_mask, Some(0xff));

        let update = apply_line_control(0, &control(STOP_BITS_2, NO_PARITY, 5));
        assert_eq!(update.status, STATUS_INVALID_PARAMETER);
        assert_eq!(update.valid_data_mask, Some(0x1f));
    }

    #[test]
    fn out_of_range_enumerators_are_rejected() {
        for word_length in [0u32, 4, 9, 255] {
            assert_eq!(
                apply_line_control(0, &control(STOP_BIT_1, NO_PARITY, word_length)).status,
                STATUS_INVALID_PARAMETER,
                "word length {word_length}"
            );
        }
        for stop_bits in [3u32, 4, 255] {
            assert_eq!(
                apply_line_control(0, &control(stop_bits, NO_PARITY, 8)).status,
                STATUS_INVALID_PARAMETER,
                "stop bits {stop_bits}"
            );
        }
        for parity in [5u32, 6, 255] {
            assert_eq!(
                apply_line_control(0, &control(STOP_BIT_1, parity, 8)).status,
                STATUS_INVALID_PARAMETER,
                "parity {parity}"
            );
        }
    }

    #[test]
    fn the_decode_is_total_for_every_register_value() {
        // The parity and stop-bit decodes fall through to their zero values instead
        // of failing, so every bit combination a register can reach has an answer -
        // the C++ `if / else if` chains leave the zeroed struct alone.
        for register in 0u32..=0xff {
            let decoded = decode_line_control(register);
            assert!((5..=8).contains(&decoded.WordLength), "{register:#04x}");
            assert!(decoded.Parity <= SPACE_PARITY as u8, "{register:#04x}");
            assert!(decoded.StopBits <= STOP_BITS_2 as u8, "{register:#04x}");
        }

        // A parity pattern the encoder never writes decodes to NO_PARITY, and the
        // 0x04 stop bit at 5 data bits decodes to 1.5 - the encodings overlap.
        assert_eq!(decode_line_control(0x10).Parity, NO_PARITY as u8);
        assert_eq!(decode_line_control(0x00).StopBits, STOP_BIT_1 as u8);
        assert_eq!(decode_line_control(0x04).StopBits, STOP_BITS_1_5 as u8);
        assert_eq!(
            decode_line_control(0x04 | SERIAL_8_DATA).StopBits,
            STOP_BITS_2 as u8
        );
    }

    #[test]
    fn modem_status_is_the_documented_constant() {
        assert_eq!(MODEM_STATUS, 0xb0);
    }
}
