//! USB transport: vendor control transfers plus the bulk endpoints.

use std::time::{Duration, Instant};

use nusb::MaybeFuture;
use nusb::transfer::{Buffer, Bulk, ControlIn, ControlOut, ControlType, In, Interrupt, Out, Recipient};

use crate::error::{Error, Result};

pub const VENDOR_ID: u16 = 0x07b3;
pub const PRODUCT_ID: u16 = 0x1825;

const EP_BULK_IN: u8 = 0x81;
const EP_BULK_OUT: u8 = 0x02;
const EP_INTERRUPT_IN: u8 = 0x83;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Everything the driver needs from the device. Time goes through the
/// transport too, so a simulated device can run the driver on a virtual clock.
pub trait Transport {
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()>;
    fn control_in(&mut self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>>;
    /// Reads up to `len` bytes from the bulk IN endpoint.
    fn bulk_in(&mut self, len: usize) -> Result<Vec<u8>>;
    fn bulk_out(&mut self, data: &[u8]) -> Result<()>;

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
    fn now(&self) -> Instant {
        Instant::now()
    }
    /// A front-panel button byte, if one arrived (non-blocking).
    fn poll_button(&mut self) -> Result<Option<u8>> {
        Ok(None)
    }
    /// Stops listening for buttons (before a scan: no button read is kept in
    /// flight during bulk transfers).
    fn pause_buttons(&mut self) {}
}

/// Link speed as negotiated by the host controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpeed {
    Full,
    High,
    Other,
}

pub struct NusbTransport {
    interface: nusb::Interface,
    ep_in: nusb::Endpoint<Bulk, In>,
    ep_out: nusb::Endpoint<Bulk, Out>,
    /// Interrupt endpoint 0x83: one byte per front-panel button press.
    ep_int: nusb::Endpoint<Interrupt, In>,
    speed: Option<LinkSpeed>,
    buttons: ButtonPoll,
}

struct ButtonPoll {
    errors: u32,
    retry_at: Instant,
}

impl NusbTransport {
    /// Opens the scanner. A port reset makes it renegotiate its link speed;
    /// after one (SANE resets on every close) it sometimes comes back at USB
    /// 1.1, so reset again until it is on USB 2.0.
    pub fn open() -> Result<Self> {
        let mut info = find_device()?;
        for attempt in 1..=USB2_RETRIES {
            if link_speed(&info) != Some(LinkSpeed::Full) {
                break;
            }
            log::warn!("scanner on a USB 1.1 link; resetting it (attempt {attempt}/{USB2_RETRIES})");
            info.open().wait().map_err(usb_err)?.reset().wait().map_err(usb_err)?;
            std::thread::sleep(Duration::from_secs(2));
            info = find_device()?;
        }
        let speed = link_speed(&info);
        let device = info.open().wait().map_err(usb_err)?;
        let interface = claim(&device)?;
        let ep_in = interface.endpoint::<Bulk, In>(EP_BULK_IN).map_err(usb_err)?;
        let ep_out = interface.endpoint::<Bulk, Out>(EP_BULK_OUT).map_err(usb_err)?;
        let ep_int = interface.endpoint::<Interrupt, In>(EP_INTERRUPT_IN).map_err(usb_err)?;
        let buttons = ButtonPoll { errors: 0, retry_at: Instant::now() };
        Ok(Self { interface, ep_in, ep_out, ep_int, speed, buttons })
    }

    pub fn link_speed(&self) -> Option<LinkSpeed> {
        self.speed
    }
}

impl Transport for NusbTransport {
    fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data,
                },
                TIMEOUT,
            )
            .wait()
            .map_err(usb_err)
    }

    fn control_in(&mut self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>> {
        self.interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    length: len,
                },
                TIMEOUT,
            )
            .wait()
            .map_err(usb_err)
    }

    fn bulk_in(&mut self, len: usize) -> Result<Vec<u8>> {
        // IN requests must be whole packets; the device ends the transfer
        // with a short packet after the announced size.
        let packet = self.ep_in.max_packet_size();
        let requested = len.div_ceil(packet) * packet;
        let completion = self.ep_in.transfer_blocking(Buffer::new(requested), TIMEOUT);
        completion.status.map_err(usb_err)?;
        let mut data = completion.buffer.into_vec();
        data.truncate(completion.actual_len.min(len));
        Ok(data)
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<()> {
        let completion = self.ep_out.transfer_blocking(data.to_vec().into(), TIMEOUT);
        completion.status.map_err(usb_err)
    }

    /// The scanner buffers a press until the endpoint is read, so polling a
    /// few times a second while idle cannot miss one.
    fn poll_button(&mut self) -> Result<Option<u8>> {
        if Instant::now() < self.buttons.retry_at {
            return Ok(None);
        }
        if self.ep_int.pending() == 0 {
            let packet = self.ep_int.max_packet_size();
            self.ep_int.submit(Buffer::new(packet));
        }
        let Some(completion) = self.ep_int.wait_next_complete(Duration::ZERO) else {
            return Ok(None);
        };
        match completion.status {
            Ok(()) => {
                self.buttons.errors = 0;
                Ok(completion.buffer.first().copied().filter(|_| completion.actual_len > 0))
            }
            Err(nusb::transfer::TransferError::Disconnected) => Err(Error::Usb("device disconnected".into())),
            Err(e) => {
                // A stalled endpoint stays stalled until the halt is cleared.
                if self.buttons.errors == 0 {
                    log::warn!("button endpoint: {e}; clearing it and retrying");
                }
                self.buttons.errors += 1;
                let _ = self.ep_int.clear_halt().wait();
                let backoff = Duration::from_secs(1 << self.buttons.errors.min(5));
                self.buttons.retry_at = Instant::now() + backoff;
                Ok(None)
            }
        }
    }

    fn pause_buttons(&mut self) {
        if self.ep_int.pending() > 0 {
            self.ep_int.cancel_all();
            while self.ep_int.pending() > 0 {
                if self.ep_int.wait_next_complete(Duration::from_millis(100)).is_none() {
                    break;
                }
            }
        }
    }
}

const USB2_RETRIES: u32 = 4;

/// After a reset macOS can leave the device unconfigured (no interfaces yet).
fn claim(device: &nusb::Device) -> Result<nusb::Interface> {
    let mut last = None;
    for _ in 0..3 {
        match device.claim_interface(0).wait() {
            Ok(interface) => return Ok(interface),
            Err(e) => last = Some(e),
        }
        device.set_configuration(1).wait().map_err(usb_err)?;
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(usb_err(last.expect("at least one attempt")))
}

fn find_device() -> Result<nusb::DeviceInfo> {
    nusb::list_devices()
        .wait()
        .map_err(usb_err)?
        .find(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .ok_or(Error::NotFound)
}

fn link_speed(info: &nusb::DeviceInfo) -> Option<LinkSpeed> {
    info.speed().map(|s| match s {
        nusb::Speed::Full => LinkSpeed::Full,
        nusb::Speed::High => LinkSpeed::High,
        _ => LinkSpeed::Other,
    })
}

fn usb_err(e: impl std::fmt::Display) -> Error {
    Error::Usb(e.to_string())
}
