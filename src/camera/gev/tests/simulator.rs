//! Paced GVSP stream source for the production receiver. No camera or GVCP server.
use super::*;

const SIDE: u32 = 2048;
const PIXELS: usize = (SIDE * SIDE) as usize;

// Ethernet header, FCS, preamble/SFD and interframe gap, plus IPv4 and UDP.
// Minimum Ethernet frame occupies 84 bytes including preamble and gap.
fn wire_bytes(udp_payload: usize) -> u64 {
    (udp_payload as u64 + 38 + 28).max(84)
}

struct Camera {
    socket: UdpSocket,
    start: Instant,
    delay: Duration,
    catchup: Duration,
    wire: u64,
    packets: u64,
    mbps: u64,
}

impl Camera {
    fn send(&mut self, packet: &[u8]) {
        // Absolute deadlines avoid accumulating syscall overhead per packet.
        let deadline = self.start + self.delay + Duration::from_nanos(self.wire * 8000 / self.mbps);
        // After preemption, slip the schedule instead of replaying an
        // arbitrarily large backlog at the maximum loopback rate.
        self.delay += deadline.elapsed().saturating_sub(self.catchup);
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
        assert_eq!(self.socket.send(packet).unwrap(), packet.len());
        self.wire += wire_bytes(packet.len());
        self.packets += 1;
    }

    fn frame(&mut self, id: u16, stride: usize, omit: bool) {
        let mut start = leader(id, SIDE, SIDE);
        start.resize(44, 0); // offsets and padding
        self.send(&start);
        let mut data = header(3, id, 0);
        data.resize(stride + 8, 0x55);
        // Embed the frame sequence in the first two Mono8 pixels.
        data[8..10].copy_from_slice(&id.to_be_bytes());
        let count = PIXELS.div_ceil(stride);
        for i in 0..count {
            if omit && i == 1 {
                continue;
            }
            data[5..8].copy_from_slice(&((i + 1) as u32).to_be_bytes()[1..]);
            self.send(&data[..8 + stride.min(PIXELS - i * stride)]);
        }
        self.send(&trailer(id, count as u32 + 1, SIDE));
    }
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |s| s.parse().expect(name))
}

#[test]
#[ignore = "manual high-rate loopback measurement"]
fn simulate_gige() {
    let mtu = setting("GEV_SIM_MTU", 9000);
    let frames = setting("GEV_SIM_FRAMES", 1500);
    let mbps = setting("GEV_SIM_MBPS", 5000);
    let every = setting("GEV_SIM_DROP_EVERY", 0);
    assert!((576..=9000).contains(&mtu));
    assert!((1..=65535).contains(&frames));
    assert!((100..=10000).contains(&mbps));
    let stride = gvsp_stride(mtu as u32);
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (socket, capacity) =
        nic::bind_gvsp_socket(local, RECV_BUFFER_REQUEST, RX_POLL_TIMEOUT).unwrap();
    let tx = UdpSocket::bind((local, 0)).unwrap();
    tx.connect(socket.local_addr().unwrap()).unwrap();
    eprintln!(
        "MTU={mtu} target={mbps} Mb/s receive buffer={capacity} B {}",
        socket.coalescing_status()
    );

    let rx = RxState::new(stride);
    let shared = rx.shared.clone();
    let recycle = rx.recycle.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let (raw_tx, raw_rx) = bounded(2);
    let (log, _logs) = bounded(16);
    let receiver = std::thread::spawn(move || rx_thread(socket, rx, raw_tx, flag, log));
    let decoder = std::thread::spawn(move || {
        let mut pixels = Vec::with_capacity(PIXELS);
        let mut last = 0;
        let mut decoded = 0u64;
        for (payload, geom) in raw_rx {
            assert_eq!(
                decode_payload(&payload, &geom, &mut pixels),
                Some((SIDE, SIDE, 8))
            );
            std::hint::black_box(&pixels);
            let id = pixels[0] << 8 | pixels[1];
            assert!(id > last && u64::from(id) <= frames);
            assert!(every == 0 || u64::from(id) % every != 0);
            last = id;
            decoded += 1;
            let _ = recycle.try_send(payload);
        }
        decoded
    });

    // Match the receiver QoS so the simulated camera can keep pacing.
    let _ = platform::raise_thread_priority();
    let catchup = Duration::from_micros(setting("GEV_SIM_CATCHUP_US", 100));
    let mut camera = Camera {
        socket: tx,
        start: Instant::now(),
        delay: Duration::ZERO,
        catchup,
        wire: 0,
        packets: 0,
        mbps,
    };
    for i in 1..=frames {
        camera.frame(i as u16, stride, every != 0 && i % every == 0);
    }
    let elapsed = camera.start.elapsed().as_secs_f64();
    // Allow queued datagrams to drain even when the last trailer was lost.
    std::thread::sleep(Duration::from_millis(250));
    stop.store(true, Ordering::Relaxed);
    receiver.join().unwrap();
    let decoded = decoder.join().unwrap();
    let received = shared.packets.load(Ordering::Relaxed);
    let complete = shared.completed.load(Ordering::Relaxed);
    let handoff = shared.raw_dropped.load(Ordering::Relaxed);
    let injected = frames.checked_div(every).unwrap_or(0);
    eprintln!(
        "catch-up limit={catchup:?} schedule slip={:?}",
        camera.delay
    );
    eprintln!("{elapsed:.3}s offered={:.3} Gb/s ({:.0} packets/s, {:.2} fps) UDP sent={} received={} missing={}",
        camera.wire as f64 * 8e-9 / elapsed, camera.packets as f64 / elapsed, frames as f64 / elapsed,
        camera.packets, received, camera.packets - received);
    eprintln!("frames={frames} injected={injected} incomplete_or_absent={} complete={complete} handoff_drops={handoff} decoded={decoded} unexpected_drops={}",
        frames - complete, frames - injected - decoded);
    assert_eq!(complete, decoded + handoff);
    assert_eq!(decoded + injected, frames, "unexpected frame loss");
    assert!(
        camera.wire as f64 * 8e-6 / elapsed >= mbps as f64 * 0.99,
        "sender fell more than 1% short of the target"
    );
}
