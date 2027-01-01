mod support;

use std::io::Cursor;

use delog_parsers::{LogParser, McapParser};
use support::*;

fn random(seed: u64) -> impl FnMut() -> u64 {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1);
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    }
}

fn mutate(data: &mut Vec<u8>, next: &mut impl FnMut() -> u64) {
    for _ in 0..1 + next() % 4 {
        if data.is_empty() {
            return;
        }
        let at = next() as usize % data.len();
        match next() % 4 {
            0 => data[at] ^= 1 << (next() % 8),
            1 => data[at] = next() as u8,
            2 => data.truncate(at),
            _ => data.insert(at, next() as u8),
        }
    }
}

fn run(bytes: Vec<u8>) {
    let ctl = control(bytes.len());
    let _ = McapParser.parse(Box::new(Cursor::new(bytes)), &mut Collect::default(), &ctl);
}

#[test]
fn mutated_descriptors_and_payloads_never_panic() {
    let pool = pool();
    let descriptor = pool.encode_to_vec();
    let payload = encode(
        &pool,
        "test.v1.Nav",
        "position { x: 1 } text: \"a\" cov: [1, 2] tags { key: \"k\" value: 1 } at { seconds: 1 }",
    );
    for seed in 0..1500 {
        let mut next = random(seed);
        let (mut descriptor, mut data) = (descriptor.clone(), payload.clone());
        mutate(&mut descriptor, &mut next);
        mutate(&mut data, &mut next);
        run(mcap_file(|w| {
            let ch = channel(w, "/m", "protobuf", "test.v1.Nav", "protobuf", &descriptor);
            message(w, ch, next(), next(), &data);
            message(w, ch, 5, 5, &payload);
        }));
    }
}

#[test]
fn mutated_containers_never_panic() {
    let pool = pool();
    let options = mcap::WriteOptions::new()
        .compression(None)
        .calculate_chunk_crcs(false)
        .calculate_data_section_crc(false)
        .calculate_summary_section_crc(false);
    let file = write_mcap(options, |w| {
        for (topic, ty) in [("/a", "test.v1.Batch"), ("/b", "test.v1.Tracks")] {
            let ch = proto_channel(w, &pool, topic, ty);
            for i in 0..4 {
                message(w, ch, i, i, &[0x12, 0x00, 0x0a, 0x00]);
            }
        }
    });
    for seed in 0..1500 {
        let mut next = random(seed);
        let mut bytes = file.clone();
        mutate(&mut bytes, &mut next);
        run(bytes);
    }
}

#[test]
fn a_huge_claimed_length_never_sizes_an_allocation() {
    struct Small(Cursor<Vec<u8>>);
    impl std::io::Read for Small {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            assert!(buf.len() < 1 << 20, "asked for {} bytes", buf.len());
            self.0.read(buf)
        }
    }
    impl std::io::Seek for Small {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }
    let mut chunk = b"\x89MCAP0\r\n\x06".to_vec();
    chunk.extend(1_000_000_000_000u64.to_le_bytes());
    chunk.extend([0; 28]);
    chunk.extend(2_000_000_000u32.to_le_bytes());
    chunk.extend([0; 64]);
    let mut record = b"\x89MCAP0\r\n\x01".to_vec();
    record.extend(200_000_000u64.to_le_bytes());
    record.extend([0; 64]);
    for bytes in [chunk, record] {
        let ctl = control(bytes.len());
        let src = Box::new(Small(Cursor::new(bytes)));
        let _ = McapParser.parse(src, &mut Collect::default(), &ctl);
    }
}

fn finishes(bytes: Vec<u8>) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        run(bytes);
        let _ = tx.send(());
    });
    rx.recv_timeout(std::time::Duration::from_secs(20))
        .expect("the parser must finish");
}

fn find_record(file: &[u8], wanted: u8) -> usize {
    let mut at = 8;
    while file[at] != wanted {
        let len = u64::from_le_bytes(file[at + 1..at + 9].try_into().unwrap());
        at += 9 + len as usize;
    }
    at
}

#[test]
fn a_chunk_shorter_than_its_compressed_data_ends_the_file() {
    for compression in [mcap::Compression::Zstd, mcap::Compression::Lz4] {
        let options = mcap::WriteOptions::new().compression(Some(compression));
        let mut file = write_mcap(options, |w| {
            let ch = channel(w, "/a", "json", "", "", b"");
            for i in 0..200 {
                message(w, ch, i, i, format!("{{\"a\":{}}}", i * 7919).as_bytes());
            }
        });
        let chunk = find_record(&file, 6) + 9;
        let name = u32::from_le_bytes(file[chunk + 28..chunk + 32].try_into().unwrap()) as usize;
        let at = chunk + 32 + name;
        let size = u64::from_le_bytes(file[at..at + 8].try_into().unwrap());
        for short in [size - 1, size / 2, 5, 0] {
            file[at..at + 8].copy_from_slice(&short.to_le_bytes());
            file.truncate(at + 8 + size as usize);
            finishes(file.clone());
        }
    }
}

#[test]
fn short_records_never_panic() {
    for opcode in 1..=0x10u8 {
        for len in 0..64usize {
            for fill in [0u8, 1, 0x7f, 0xff] {
                let mut file = b"\x89MCAP0\r\n".to_vec();
                file.push(opcode);
                file.extend((len as u64).to_le_bytes());
                file.extend(vec![fill; len]);
                run(file);
            }
        }
    }
}
