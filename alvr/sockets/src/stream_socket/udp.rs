use super::{
    MultiplexedSocketReader, MultiplexedSocketWriter, ReconstructedPacket, StreamRecvQueues,
};
use crate::LOCAL_IP;
use alvr_common::{ConResult, HandleTryAgain, anyhow::Result};
use alvr_session::{DscpTos, SocketBufferConfig};
use socket2::Socket;
use std::{
    cmp::Ordering,
    collections::HashMap,
    mem::{self, MaybeUninit},
    net::{IpAddr, UdpSocket},
    time::Duration,
};

pub const SHARD_PREFIX_SIZE: usize = mem::size_of::<u16>() // stream ID
    + mem::size_of::<u32>() // packet index
    + mem::size_of::<u32>() // shards count
    + mem::size_of::<u32>(); // shards index

// Create tokio socket, convert to socket2, apply settings, convert back to tokio. This is done to
// let tokio set all the internal parameters it needs from the start.
pub fn bind(
    port: u16,
    dscp: Option<DscpTos>,
    buffer_config: SocketBufferConfig,
) -> Result<UdpSocket> {
    let socket = UdpSocket::bind((LOCAL_IP, port))?.into();

    crate::set_socket_buffers(&socket, buffer_config).ok();
    crate::set_dscp(&socket, dscp);

    Ok(socket.into())
}

pub fn connect(socket: &UdpSocket, peer_ip: IpAddr, port: u16, timeout: Duration) -> Result<()> {
    socket.connect((peer_ip, port))?;
    socket.set_read_timeout(Some(timeout))?;

    Ok(())
}

pub struct MultiplexedUdpWriter {
    inner: UdpSocket,
    max_packet_size: usize,
}

impl MultiplexedSocketWriter for MultiplexedUdpWriter {
    fn payload_offset(&self) -> usize {
        SHARD_PREFIX_SIZE
    }

    fn send(&mut self, stream_id: u16, packet_index: u32, buffer: &mut Vec<u8>) -> Result<()> {
        let max_shard_size = self.max_packet_size - SHARD_PREFIX_SIZE;
        let payload_size = buffer.len() - SHARD_PREFIX_SIZE;
        // rounding up:
        let shards_count = payload_size.div_ceil(max_shard_size);

        for shard_idx in 0..shards_count {
            // this overlaps with the previous shard, this is intended behavior and allows to
            // reduce allocations
            let shard_start_position = shard_idx * max_shard_size;
            let shard_size = usize::min(max_shard_size, payload_size - shard_start_position);

            let shard_view = &mut buffer[shard_start_position..][..SHARD_PREFIX_SIZE + shard_size];

            shard_view[0..2].copy_from_slice(&stream_id.to_le_bytes());
            shard_view[2..6].copy_from_slice(&packet_index.to_le_bytes());
            shard_view[6..10].copy_from_slice(&(shards_count as u32).to_le_bytes());
            shard_view[10..14].copy_from_slice(&(shard_idx as u32).to_le_bytes());

            self.inner.send(shard_view)?;
        }

        Ok(())
    }
}

// Upper bound for a reconstructed packet, to protect against corrupted shard counts.
const MAX_RECONSTRUCTED_PACKET_SIZE: usize = 256 * 1024 * 1024;

// Largest possible UDP payload. The receive scratch buffer has this size so a datagram is never
// truncated, whatever max_packet_size the peer uses.
const MAX_DATAGRAM_SIZE: usize = 65536;

// We need to store the size seaparately because we use use the buffer as unallocated memory and
// the capacity cannot be set precisely.
// Note: the final buffer keeps space for the prefix at the start, to match the layout expected by
// the stream receivers (payload_offset == SHARD_PREFIX_SIZE).
struct InProgressPacket {
    buffer: Vec<u8>,    // contains the prefix
    buffer_size: usize, // size of the packet counting prefix
    shards_count: usize,
    // ALVR Lite: bitmap + counter instead of a HashSet<usize> (no hashing per shard)
    received_shards_bitmap: Vec<u64>,
    received_shards_count: usize,
}

impl InProgressPacket {
    fn has_shard(&self, shard_index: usize) -> bool {
        self.received_shards_bitmap
            .get(shard_index / 64)
            .is_some_and(|word| word & (1 << (shard_index % 64)) != 0)
    }

    fn mark_shard(&mut self, shard_index: usize) {
        if let Some(word) = self.received_shards_bitmap.get_mut(shard_index / 64) {
            *word |= 1 << (shard_index % 64);
            self.received_shards_count += 1;
        }
    }
}

pub struct MultiplexedUdpReader {
    inner: Socket,
    max_packet_size: usize,
    in_progress_packets: HashMap<u16, HashMap<u32, InProgressPacket>>,
    // ALVR Lite: each datagram is received here with a single recv() call. The previous
    // implementation used two syscalls per shard (MSG_PEEK of the prefix, then recv() straight
    // into the destination). A syscall costs much more than copying one shard (~1.4KB), especially
    // on the headset CPU, and video frames are made of tens to hundreds of shards.
    scratch: Box<[MaybeUninit<u8>]>,
}

impl MultiplexedSocketReader for MultiplexedUdpReader {
    fn payload_offset(&self) -> usize {
        SHARD_PREFIX_SIZE
    }

    fn recv(&mut self, stream_queues: &HashMap<u16, StreamRecvQueues>) -> ConResult {
        let max_shard_data_size = self.max_packet_size - SHARD_PREFIX_SIZE;

        let received_size = self.inner.recv(&mut self.scratch).handle_try_again()?;

        // Safety: recv() initialized the first `received_size` bytes of the scratch buffer, and
        // received_size <= scratch.len()
        let datagram = unsafe {
            std::slice::from_raw_parts(self.scratch.as_ptr().cast::<u8>(), received_size)
        };

        if datagram.len() < SHARD_PREFIX_SIZE {
            return alvr_common::try_again();
        }

        // The values obtained from the prefix (stream ID, packet index, shards count, shard index)
        // could be corrupted somehow. This method has safety checks against corrupted values and
        // the relative packet would be discarded.
        let stream_id = u16::from_le_bytes(datagram[0..2].try_into().unwrap());
        let packet_index = u32::from_le_bytes(datagram[2..6].try_into().unwrap());
        let maybe_shards_count = u32::from_le_bytes(datagram[6..10].try_into().unwrap()) as usize;
        let shard_index = u32::from_le_bytes(datagram[10..14].try_into().unwrap()) as usize;
        let shard_payload = &datagram[SHARD_PREFIX_SIZE..];

        if maybe_shards_count == 0
            || shard_payload.len() > max_shard_data_size
            // Upper bound for a corrupted shards count: no packet can be larger than this
            || maybe_shards_count > MAX_RECONSTRUCTED_PACKET_SIZE / max_shard_data_size.max(1)
        {
            return alvr_common::try_again();
        }

        let Some(queues) = stream_queues.get(&stream_id) else {
            return alvr_common::try_again();
        };
        let in_progress_packets = self.in_progress_packets.entry(stream_id).or_default();

        let in_progress_packet = if let Some(packet) = in_progress_packets.get_mut(&packet_index) {
            packet
        } else if let Some(mut buffer) = queues.used_buffer_receiver.try_recv().ok().or_else(|| {
            // By default, try to dequeue a used buffer. In case none were found, recycle one of the
            // in progress packets, chances are these buffers are "dead" because one of their shards
            // has been dropped by the network.
            let idx = *in_progress_packets.iter().next()?.0;
            Some(in_progress_packets.remove(&idx).unwrap().buffer)
        }) {
            // The first shard prefix will dictate the actual number of shards of the packet. The
            // reserved capacity is an upper bound: we don't know yet the exact size, the last
            // shard could be smaller than max_shard_data_size
            buffer.clear();
            buffer.reserve(SHARD_PREFIX_SIZE + max_shard_data_size * maybe_shards_count);

            in_progress_packets
                .entry(packet_index)
                .or_insert(InProgressPacket {
                    buffer,
                    buffer_size: 0,
                    shards_count: maybe_shards_count,
                    received_shards_bitmap: vec![0; maybe_shards_count.div_ceil(64)],
                    received_shards_count: 0,
                })
        } else {
            // This branch may be hit in case the thread related to the stream hangs for some reason
            return alvr_common::try_again();
        };

        if shard_index >= in_progress_packet.shards_count
            || in_progress_packet.has_shard(shard_index)
        {
            return alvr_common::try_again();
        }

        let packet_start_index = shard_index * max_shard_data_size;
        let shard_data_start = packet_start_index + SHARD_PREFIX_SIZE;
        let shard_data_end = shard_data_start + shard_payload.len();

        // Note: this is a MaybeUninit slice. Its length is at least
        // SHARD_PREFIX_SIZE + max_shard_data_size * shards_count because of the reserve() above.
        let spare = in_progress_packet.buffer.spare_capacity_mut();
        if shard_data_end > spare.len() {
            return alvr_common::try_again();
        }

        // Safety: bounds checked above; source and destination never overlap (scratch vs packet
        // buffer)
        unsafe {
            if shard_index == 0 {
                // Initialize the prefix area of the reconstructed packet
                std::ptr::copy_nonoverlapping(
                    datagram.as_ptr(),
                    spare.as_mut_ptr().cast::<u8>(),
                    SHARD_PREFIX_SIZE,
                );
            }

            std::ptr::copy_nonoverlapping(
                shard_payload.as_ptr(),
                spare.as_mut_ptr().cast::<u8>().add(shard_data_start),
                shard_payload.len(),
            );
        }

        in_progress_packet.buffer_size = usize::max(in_progress_packet.buffer_size, shard_data_end);
        in_progress_packet.mark_shard(shard_index);

        // Check if packet is complete (and not dummy) and send
        if in_progress_packet.received_shards_count == in_progress_packet.shards_count {
            if let Some(mut packet) = in_progress_packets.remove(&packet_index) {
                // All writing was done to uninit capacity, here we set the final buffer length.
                // Safety: every shard (including shard 0, which writes the prefix) has been
                // received, so all bytes up to buffer_size are initialized.
                unsafe { packet.buffer.set_len(packet.buffer_size) };

                queues
                    .packet_queue
                    .send(ReconstructedPacket {
                        index: packet_index,
                        buffer: packet.buffer,
                    })
                    .ok();
            }

            // Discard older in-progress packets
            while let Some((idx, _)) = in_progress_packets
                .iter()
                .find(|(idx, _)| super::wrapping_cmp(**idx, packet_index) == Ordering::Less)
            {
                let idx = *idx; // fix borrow rule
                let packet = in_progress_packets.remove(&idx).unwrap();

                // Recycle buffer
                queues.used_buffer_sender.send(packet.buffer).ok();
            }
        }

        Ok(())
    }
}

pub fn split_multiplexed(
    socket: UdpSocket,
    max_packet_size: usize,
) -> Result<(
    Box<dyn MultiplexedSocketWriter + Send>,
    Box<dyn MultiplexedSocketReader + Send>,
)> {
    let writer = MultiplexedUdpWriter {
        inner: socket.try_clone()?,
        max_packet_size,
    };

    let reader = MultiplexedUdpReader {
        inner: socket.into(),
        max_packet_size,
        in_progress_packets: HashMap::new(),
        scratch: vec![MaybeUninit::uninit(); MAX_DATAGRAM_SIZE].into_boxed_slice(),
    };

    Ok((Box::new(writer), Box::new(reader)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn queues() -> (StreamRecvQueues, mpsc::Receiver<ReconstructedPacket>) {
        let (packet_sender, packet_receiver) = mpsc::channel();
        let (used_buffer_sender, used_buffer_receiver) = mpsc::channel();
        for _ in 0..4 {
            used_buffer_sender.send(vec![]).unwrap();
        }

        (
            StreamRecvQueues {
                used_buffer_sender,
                used_buffer_receiver,
                packet_queue: packet_sender,
            },
            packet_receiver,
        )
    }

    #[test]
    fn multi_shard_packets_are_reassembled() {
        const MAX_PACKET_SIZE: usize = 64;

        let receiver_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let sender_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sender_socket
            .connect(receiver_socket.local_addr().unwrap())
            .unwrap();
        receiver_socket
            .connect(sender_socket.local_addr().unwrap())
            .unwrap();
        receiver_socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let (_, mut reader) = split_multiplexed(receiver_socket, MAX_PACKET_SIZE).unwrap();
        let (mut writer, _) = split_multiplexed(sender_socket, MAX_PACKET_SIZE).unwrap();

        let (queues, packet_receiver) = queues();
        let stream_queues = HashMap::from([(7_u16, queues)]);

        for (packet_index, payload_size) in [(0_u32, 1_usize), (1, 50), (2, 1000), (3, 4097)] {
            let payload = (0..payload_size)
                .map(|i| (i * 31 + 7) as u8)
                .collect::<Vec<_>>();

            let mut buffer = vec![0; SHARD_PREFIX_SIZE];
            buffer.extend_from_slice(&payload);
            writer.send(7, packet_index, &mut buffer).unwrap();

            let shards_count = payload_size.div_ceil(MAX_PACKET_SIZE - SHARD_PREFIX_SIZE);
            for _ in 0..shards_count {
                assert!(reader.recv(&stream_queues).is_ok());
            }

            let packet = packet_receiver.try_recv().unwrap();
            assert_eq!(packet.index, packet_index);
            assert_eq!(&packet.buffer[SHARD_PREFIX_SIZE..], &payload[..]);

            // Give the buffer back, like StreamReceiver does
            stream_queues[&7]
                .used_buffer_sender
                .send(packet.buffer)
                .unwrap();
        }
    }

    #[test]
    fn corrupted_and_unknown_datagrams_are_discarded() {
        let receiver_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let sender_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sender_socket
            .connect(receiver_socket.local_addr().unwrap())
            .unwrap();
        receiver_socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let (_, mut reader) = split_multiplexed(receiver_socket, 64).unwrap();
        let (queues, packet_receiver) = queues();
        let stream_queues = HashMap::from([(7_u16, queues)]);

        // Too short
        sender_socket.send(&[1, 2, 3]).unwrap();
        // Zero shards
        sender_socket
            .send(&[7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .unwrap();
        // Unknown stream
        sender_socket
            .send(&[9, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1])
            .unwrap();
        // Shard index out of range
        sender_socket
            .send(&[7, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5, 0, 0, 0, 1])
            .unwrap();

        for _ in 0..4 {
            assert!(matches!(
                reader.recv(&stream_queues),
                Err(alvr_common::ConnectionError::TryAgain(_))
            ));
        }
        assert!(packet_receiver.try_recv().is_err());
    }
}

#[cfg(test)]
mod lite_bench {
    use super::*;
    use std::{sync::mpsc, time::Instant};

    // Run with: cargo test --release -p alvr_sockets -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_udp_receive_video_frames() {
        const MAX_PACKET_SIZE: usize = 1400;
        const FRAME_SIZE: usize = 100_000;
        const FRAMES: u32 = 3000;

        let receiver_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let sender_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sender_socket
            .connect(receiver_socket.local_addr().unwrap())
            .unwrap();
        receiver_socket
            .connect(sender_socket.local_addr().unwrap())
            .unwrap();
        receiver_socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let socket2_receiver = socket2::SockRef::from(&receiver_socket);
        socket2_receiver.set_recv_buffer_size(8 * 1024 * 1024).ok();

        let (_, mut reader) = split_multiplexed(receiver_socket, MAX_PACKET_SIZE).unwrap();
        let (mut writer, _) = split_multiplexed(sender_socket, MAX_PACKET_SIZE).unwrap();

        let (packet_sender, packet_receiver) = mpsc::channel();
        let (used_buffer_sender, used_buffer_receiver) = mpsc::channel();
        for _ in 0..4 {
            used_buffer_sender.send(vec![]).unwrap();
        }
        let stream_queues = HashMap::from([(
            3_u16,
            StreamRecvQueues {
                used_buffer_sender: used_buffer_sender.clone(),
                used_buffer_receiver,
                packet_queue: packet_sender,
            },
        )]);

        let payload = vec![0xAB_u8; FRAME_SIZE];
        let shards = FRAME_SIZE.div_ceil(MAX_PACKET_SIZE - 14);
        let mut receive_time = Duration::ZERO;
        for index in 0..FRAMES {
            let mut buffer = vec![0; 14];
            buffer.extend_from_slice(&payload);
            writer.send(3, index, &mut buffer).unwrap();

            let start = Instant::now();
            for _ in 0..shards {
                assert!(reader.recv(&stream_queues).is_ok());
            }
            receive_time += start.elapsed();

            let packet = packet_receiver.try_recv().unwrap();
            assert_eq!(packet.buffer.len(), FRAME_SIZE + 14);
            used_buffer_sender.send(packet.buffer).unwrap();
        }

        println!(
            "UDP receive: {:?} per 100 KB frame ({} shards), {:?} per shard",
            receive_time / FRAMES,
            shards,
            receive_time / (FRAMES * shards as u32)
        );
    }
}
