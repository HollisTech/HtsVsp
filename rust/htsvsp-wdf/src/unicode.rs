//! `UNICODE_STRING` construction and the COM-name rules.
//!
//! Maps the string half of `ComPort/device.cpp`'s `DeviceConfigure`: the C++ builds
//! the symbolic-link name by hand (`DECLARE_UNICODE_STRING_SIZE`, `wcslen`,
//! `wcscpy_s`/`wcscat_s`) and refuses with `STATUS_BUFFER_OVERFLOW` when the result
//! would not fit (`device.cpp:270-303`). `01` calls the 32-wchar buffer "the only
//! thing between the port and a buffer overrun", so the arithmetic lives here as a
//! pure function that `cargo test` exercises, not as a pointer walk inside the
//! driver.
//!
//! Length convention, from the C: `UNICODE_STRING.Length` is the byte count of the
//! string **without** the NUL terminator, `MaximumLength` is the whole buffer in
//! bytes. Every buffer here keeps a NUL so the string can also be handed to
//! anything that expects a `PWSTR` (the C++ does exactly that with `comPort.Buffer`).

use wdk_sys::UNICODE_STRING;

use crate::nt::{STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER};

/// `\DosDevices\Global\` — `ComPort/device.h:23`.
pub const SYMBOLIC_LINK_NAME_PREFIX: &str = "\\DosDevices\\Global\\";

/// The whole symbolic-link buffer, prefix included: `SYMBOLIC_LINK_NAME_LENGTH`
/// (32) at `ComPort/device.h:22`. In wchars.
pub const SYMBOLIC_LINK_NAME_LENGTH: usize = 32;

/// `DECLARE_UNICODE_STRING_SIZE(comPort, 10)` — the `PortName` buffer
/// (`device.cpp:211`). In wchars.
pub const COM_PORT_NAME_LENGTH: usize = 10;

/// `REG_VALUENAME_PORTNAME` — `ComPort/device.h:26`.
pub const REG_VALUENAME_PORTNAME: &str = "PortName";

/// The longest port name the 32-wchar link buffer can hold (`\DosDevices\Global\`
/// is 19 wchars — the prefix is ASCII, so its byte length is its wchar length — and
/// the NUL takes one, leaving 12).
pub const MAX_PORT_NAME_LENGTH: usize =
    SYMBOLIC_LINK_NAME_LENGTH - SYMBOLIC_LINK_NAME_PREFIX.len() - 1;

/// A fixed-size UTF-16 buffer with a NUL terminator that can be handed to WDF as a
/// `UNICODE_STRING` without re-encoding.
///
/// The C++ equivalent is `DECLARE_UNICODE_STRING_SIZE(buffer, N)`: a `UNICODE_STRING`
/// whose storage is a `WCHAR` array of `N` on the caller's stack. `N` is a const
/// parameter so the buffer size is part of the type, which is what makes the
/// overflow check in [`symbolic_link_name`] checkable at compile time by reading the
/// signature.
#[derive(Clone)]
pub struct FixedUnicodeString<const N: usize> {
    /// `N` wchars, always NUL-terminated at `len`.
    units: [u16; N],
    /// Length in wchars, excluding the NUL.
    len: usize,
}

impl<const N: usize> FixedUnicodeString<N> {
    /// An empty string: `Length == 0`, buffer NUL at index 0.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            units: [0; N],
            len: 0,
        }
    }

    /// Copy `value` into a new buffer, or refuse the same way WDF would.
    ///
    /// # Errors
    /// `STATUS_BUFFER_OVERFLOW` when the UTF-16 encoding needs all `N` units, i.e.
    /// there is no room left for the NUL.
    pub fn try_from_str(value: &str) -> Result<Self, super::nt::NTSTATUS> {
        let mut out = Self::new();
        for unit in value.encode_utf16() {
            if out.len + 1 >= N {
                return Err(STATUS_BUFFER_OVERFLOW);
            }
            out.units[out.len] = unit;
            out.len += 1;
        }
        Ok(out)
    }

    /// The string as UTF-16 code units, NUL excluded — what WDF's `UNICODE_STRING`
    /// describes.
    #[must_use]
    pub fn units(&self) -> &[u16] {
        &self.units[..self.len]
    }

    /// Length in UTF-16 code units (not bytes).
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Lossy UTF-8 view, for trace lines and registry names in errors.
    #[must_use]
    pub fn as_string(&self) -> String {
        String::from_utf16_lossy(self.units())
    }

    /// The `UNICODE_STRING` WDF should see, describing this buffer.
    ///
    /// # Safety
    /// The returned struct borrows this buffer through `Buffer`. It must not
    /// outlive `self`, and `self` must not move while WDF holds it — which is why
    /// callers pass it straight into the WDF call from the same stack frame.
    #[must_use]
    pub unsafe fn as_unicode_string(&self) -> UNICODE_STRING {
        UNICODE_STRING {
            Length: (self.len * size_of::<u16>()) as u16,
            MaximumLength: (N * size_of::<u16>()) as u16,
            Buffer: self.units.as_ptr().cast_mut(),
        }
    }

    /// A `UNICODE_STRING` describing the whole buffer with `Length == 0`, which is
    /// what `WdfRegistryQueryUnicodeString` wants as its output parameter: WDF
    /// writes the value and sets `Length` itself.
    ///
    /// # Safety
    /// Same borrowing rule as [`Self::as_unicode_string`]; `set_len` must be called
    /// with the length WDF reports before the buffer is read.
    #[must_use]
    pub unsafe fn as_output_unicode_string(&self) -> UNICODE_STRING {
        UNICODE_STRING {
            Length: 0,
            MaximumLength: (N * size_of::<u16>()) as u16,
            Buffer: self.units.as_ptr().cast_mut(),
        }
    }

    /// Adopt the length WDF wrote into an output `UNICODE_STRING`.
    /// # Errors
    /// `STATUS_INVALID_PARAMETER` when the reported length does not fit the buffer
    /// (which would mean WDF wrote outside it), and `STATUS_BUFFER_OVERFLOW` when the
    /// value filled the buffer and left no room for the NUL.
    pub fn set_len(&mut self, length_in_bytes: u16) -> Result<(), super::nt::NTSTATUS> {
        if !length_in_bytes.is_multiple_of(size_of::<u16>() as u16) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let wchars = usize::from(length_in_bytes) / size_of::<u16>();
        if wchars >= N {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        self.len = wchars;
        self.units[wchars] = 0;
        for unit in &mut self.units[wchars + 1..] {
            *unit = 0;
        }
        Ok(())
    }

    /// Replace the contents with `units` (a copy), keeping the NUL.
    ///
    /// # Errors
    /// `STATUS_BUFFER_OVERFLOW` when `units` plus the NUL do not fit `N`.
    pub fn copy_from_units(&mut self, units: &[u16]) -> Result<(), super::nt::NTSTATUS> {
        if units.len() + 1 > N {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        self.units = [0; N];
        self.units[..units.len()].copy_from_slice(units);
        self.len = units.len();
        Ok(())
    }
}

impl<const N: usize> Default for FixedUnicodeString<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Debug for FixedUnicodeString<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_string())
    }
}

/// Build the `\DosDevices\Global\COMx` link name exactly as `DeviceConfigure` does.
///
/// The C++ computes `Length = wcslen(comPort) * 2 + sizeof(prefix) - sizeof(NUL)`
/// and refuses when `Length >= MaximumLength` (`device.cpp:270-279`), then copies
/// prefix and port name into a 32-wchar buffer with `wcscpy_s`/`wcscat_s`. Same
/// limit, same status: the result must leave room for the NUL, so a port name may be
/// at most 12 wchars (see [`MAX_PORT_NAME_LENGTH`]).
///
/// # Errors
/// `STATUS_BUFFER_OVERFLOW` when prefix + port name would not fit with the NUL.
pub fn symbolic_link_name(
    port_name: &str,
) -> Result<FixedUnicodeString<SYMBOLIC_LINK_NAME_LENGTH>, super::nt::NTSTATUS> {
    let mut out = FixedUnicodeString::<SYMBOLIC_LINK_NAME_LENGTH>::new();
    for unit in SYMBOLIC_LINK_NAME_PREFIX
        .encode_utf16()
        .chain(port_name.encode_utf16())
    {
        // The NUL has to fit too: at len == N-1 the next write would leave the
        // buffer unterminated, which is the case the C++ refusal is really about.
        if out.len + 1 >= SYMBOLIC_LINK_NAME_LENGTH {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        out.units[out.len] = unit;
        out.len += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nt::{STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER};

    #[test]
    fn the_link_name_is_the_prefix_plus_the_port_name() {
        let name = symbolic_link_name("COM3").expect("COM3 fits");
        assert_eq!(name.as_string(), "\\DosDevices\\Global\\COM3");
        assert_eq!(name.len(), 23);
    }

    #[test]
    fn the_unicode_string_lengths_are_bytes_without_the_nul() {
        let name = symbolic_link_name("COM3").expect("COM3 fits");
        // SAFETY: the UNICODE_STRING borrows `name` and is used in this frame only.
        let us = unsafe { name.as_unicode_string() };
        assert_eq!(us.Length, 46); // 23 wchars * 2
        assert_eq!(us.MaximumLength, 64); // 32 wchars * 2, the C++ DeclareUnicodeStringSize
        assert_eq!(us.Buffer, name.units.as_ptr().cast_mut());
    }

    #[test]
    fn a_twelve_wchar_port_name_is_the_largest_that_fits() {
        assert_eq!(MAX_PORT_NAME_LENGTH, 12);
        let name = symbolic_link_name("COM123456789").expect("19 + 12 = 31 wchars + NUL");
        assert_eq!(name.len(), 31);
        assert_eq!(name.as_string(), "\\DosDevices\\Global\\COM123456789");
    }

    #[test]
    fn a_thirteen_wchar_port_name_is_a_buffer_overflow() {
        // 19 + 13 = 32 wchars: the string would fill the buffer and leave no room
        // for the NUL. This is the exact case DeviceConfigure refuses.
        let err = symbolic_link_name("COM1234567890").expect_err("13 wchars cannot fit");
        assert_eq!(err, STATUS_BUFFER_OVERFLOW);
    }

    #[test]
    fn surrogate_pairs_count_as_two_code_units() {
        // A non-BMP character is two UTF-16 code units, so it costs two wchars of the
        // 12 available - the check must count units, not `char`s.
        let ok = symbolic_link_name("COM34567").expect("4 + 8 ASCII wchars");
        assert_eq!(ok.len(), 27);
        let too_long = symbolic_link_name("COM1\u{1F600}2345678");
        assert_eq!(
            too_long.expect_err("units overflow"),
            STATUS_BUFFER_OVERFLOW
        );
    }

    #[test]
    fn try_from_str_round_trips_and_refuses_to_fill_the_buffer() {
        let s = FixedUnicodeString::<10>::try_from_str("COM12").expect("5 wchars + NUL in 10");
        assert_eq!(s.as_string(), "COM12");
        assert_eq!(s.len(), 5);
        // 9 wchars fills 9 of 10 units, leaving the NUL: accepted.
        assert!(FixedUnicodeString::<10>::try_from_str("COM123456").is_ok());
        // 10 wchars would leave no NUL: refused, exactly like the C++ buffer limit.
        assert_eq!(
            FixedUnicodeString::<10>::try_from_str("COM1234567").expect_err("no room for NUL"),
            STATUS_BUFFER_OVERFLOW
        );
    }

    #[test]
    fn set_len_adopts_what_wdf_wrote_and_terminates_the_buffer() {
        let mut s = FixedUnicodeString::<10>::try_from_str("COM3").expect("fits");
        s.set_len(8).expect("4 wchars into a 10-wchar buffer");
        assert_eq!(s.len(), 4);
        assert_eq!(s.units().len(), 4);
        assert_eq!(
            s.units,
            [
                b'C' as u16,
                b'O' as u16,
                b'M' as u16,
                b'3' as u16,
                0,
                0,
                0,
                0,
                0,
                0
            ]
        );

        // An odd byte count cannot be a UTF-16 length.
        assert_eq!(s.set_len(3).expect_err("odd"), STATUS_INVALID_PARAMETER);
        // A length that fills the buffer leaves no NUL.
        assert_eq!(
            s.set_len(20).expect_err("20 bytes == 10 wchars"),
            STATUS_BUFFER_OVERFLOW
        );
    }

    #[test]
    fn the_output_unicode_string_starts_empty_with_the_full_maximum() {
        let s = FixedUnicodeString::<COM_PORT_NAME_LENGTH>::new();
        // SAFETY: used in this frame only.
        let us = unsafe { s.as_output_unicode_string() };
        assert_eq!(us.Length, 0);
        assert_eq!(us.MaximumLength, 20); // 10 wchars, the DECLARE_UNICODE_STRING_SIZE(comPort, 10)
    }
}
