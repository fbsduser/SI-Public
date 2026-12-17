use std::net::{UdpSocket, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use minifb::Window;
use minifb::Key;

/// Network constants
const BROADCAST_PORT: u16 = 45454;
const MAX_PACKET_SIZE: usize = 65507;

/// Protocol messages
const MSG_DISCOVERY: u8 = b'D';
const MSG_CONNECT: u8 = b'C';
const MSG_FILE_REQUEST: u8 = b'F';
const MSG_FILE_DATA: u8 = b'D';
const MSG_SCREEN_FRAME: u8 = b'S';
const MSG_EXIT: u8 = b'X';

fn main() {
    // Initialize network
    let local_socket = UdpSocket::bind("0.0.0.0:45454").unwrap();
    local_socket.set_broadcast(true).unwrap();

    // Shared state
    let disc_running = AtomicBool::new(true);

    // Discovery setup
    let (discovery_sender, discovery_receiver) = mpsc::channel::<(SocketAddr, AtomicBool)>();

    // Start discovery listener thread
    let socket_for_thread = local_socket.try_clone().unwrap();
    thread::spawn(move || {
        let mut buf = [0u8; MAX_PACKET_SIZE];
        loop {
            if !disc_running.load(Ordering::Relaxed) {
                break;
            }
            match socket_for_thread.recv_from(&mut buf) {
                Ok((_, src)) => {
                    if buf.len() >= 1 && buf[0] == MSG_DISCOVERY {
                        // Respond to the discovered peer
                        let _ = socket_for_thread.send_to(&[MSG_DISCOVERY], src);
                        // Send peer address and connection status
                        let _ = discovery_sender.send((src, AtomicBool::new(false)));
                    }
                }
                Err(e) => {
                    eprintln!("recv_from error: {}", e);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    });

    // Process discovery results in main thread
    let mut connected_peer: Option<(SocketAddr, AtomicBool)> = None;

    // Get remote peer address (optional, for direct connection)
    println!("=== RustShare - P2P Desktop Sharing ===");
    println!("Enter remote peer IP:port (or press Enter for broadcast discovery):");
    let mut remote_addr_input = String::new();
    std::io::stdin().read_line(&mut remote_addr_input).ok();
    let remote_addr = if remote_addr_input.trim().is_empty() {
        None
    } else {
        Some(remote_addr_input.trim().parse::<SocketAddr>().ok().unwrap())
    };
    if let Some(addr) = remote_addr {
        println!("Connecting directly to: {}", addr);
    } else {
        println!("Using broadcast discovery on port {}", BROADCAST_PORT);
    }

    // Create window
    let mut window = Window::new(
        "RustShare - P2P Desktop Sharing",
        800,
        600,
        minifb::WindowOptions::default()
    ).unwrap();
    window.set_target_fps(60);

    // Main loop - pixel buffer
    let mut buffer: Vec<u32> = vec![0u32; 800 * 600];

    // Main loop
    while window.is_open() && !window.is_key_down(Key::Escape) {
        // Poll for discovery updates
        while let Ok((peer_addr, _)) = discovery_receiver.try_recv() {
            eprintln!("New discovery: {}", peer_addr);
            connected_peer = Some((peer_addr, AtomicBool::new(false)));
        }

        // Update buffer color based on connection status
        let color = if connected_peer.is_some() {
            0x00FF00 // Green - connected
        } else {
            0xFF0000 // Red - no peer
        };
        for pixel in buffer.iter_mut() {
            *pixel = color;
        }

        // Send discovery broadcast (or direct if remote addr specified)
        // Use local_socket in main thread
        if let Some(addr) = remote_addr {
            let _ = local_socket.send_to(&[MSG_DISCOVERY], &format!("{}:{}", addr.ip(), addr.port())).ok();
        } else {
            let _ = local_socket.send_to(&[MSG_DISCOVERY], "255.255.255.255:45454").ok();
        }

        // Update window display
        window.update_with_buffer(&buffer, 800, 600).unwrap();

        // Process events
        window.update();
    }

    // Cleanup
    eprintln!("Application exited");
}