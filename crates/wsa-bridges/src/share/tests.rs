// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::test_support::pair;
use std::sync::Mutex;

#[test]
fn password_is_24_characters_of_the_key() {
    assert_eq!(password_from_key(&[0; 32]), "A".repeat(24));
    let mut key = [0u8; 32];
    key[..3].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    assert_eq!(&password_from_key(&key)[..4], "____");
    key[..3].copy_from_slice(&[0xFB, 0xEF, 0xBE]); // 111110 111110 111110 111110
    assert_eq!(&password_from_key(&key)[..4], "++++".replace('+', "-"));
    key[20] = 0xFF; // past the 18 bytes used
    assert_eq!(password_from_key(&key).len(), 24);
    assert_eq!(&password_from_key(&key)[4..], "A".repeat(20));
}

#[test]
fn nt_hash_of_a_known_password() {
    let h = nt_hash("password").unwrap();
    assert_eq!(h[..4], [0x88, 0x46, 0xf7, 0xea]);
}

#[test]
fn free_letters_from_z_down_the_last_first() {
    assert_eq!(free_letter(0, ""), Some("Z:".into()));
    assert_eq!(free_letter(letter_bit('Z'), ""), Some("Y:".into()));
    assert_eq!(free_letter(0, "M:"), Some("M:".into()));
    assert_eq!(free_letter(letter_bit('M'), "M:"), Some("Z:".into()));
    assert_eq!(free_letter(0, "C:"), Some("Z:".into()), "never below D:");
    assert_eq!(free_letter(0, "m:"), Some("Z:".into()), "the C++ takes upper case only");
    assert_eq!(free_letter(0, "MM"), Some("Z:".into()));
    let all: u32 = ('D'..='Z').map(letter_bit).sum();
    assert_eq!(free_letter(all, "Q:"), None);
    assert_eq!(free_letter(all & !letter_bit('E'), ""), Some("E:".into()));
    assert_eq!(letter_bit('a'), 1);
    assert_eq!(letter_bit('1'), 0);
}

#[derive(Default)]
struct FakeMapper {
    mapped: Mutex<Vec<(String, u16)>>,
    unmapped: Mutex<Vec<String>>,
}

impl DriveMapper for FakeMapper {
    fn map(&self, password: &str, port: u16, _stop: &StopToken) -> Option<Mapped> {
        self.mapped.lock().unwrap().push((password.into(), port));
        Some(Mapped {
            letter: "Z:".into(),
            elevated: false,
        })
    }
    fn unmap(&self, mapped: &Mapped) {
        self.unmapped.lock().unwrap().push(mapped.letter.clone());
    }
}

struct FakeDrive {
    smbd: TcpListener,
    mapper: FakeMapper,
}

impl DriveEnv for FakeDrive {
    type Stream = TcpStream;
    fn connect_android(&self, stop: &StopToken) -> Option<TcpStream> {
        if stop.is_stopped() {
            return None;
        }
        TcpStream::connect(self.smbd.local_addr().unwrap()).ok()
    }
    fn mapper(&self) -> &dyn DriveMapper {
        &self.mapper
    }
}

#[test]
fn session_maps_relays_and_unmaps() {
    let env = FakeDrive {
        smbd: TcpListener::bind("127.0.0.1:0").unwrap(),
        mapper: FakeMapper::default(),
    };
    let (host, android) = pair();
    let hash = [0xAB; 16];
    let sid = [7; 12];
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &StopToken::never(), &hash, &sid, "pw", &env));
        let mut hello = [0u8; ControlHello::SIZE];
        assert!(read_exact(&android, &mut hello));
        assert_eq!(
            ControlHello::decode(&hello).unwrap(),
            ControlHello {
                password_hash: hash,
                server_sid: sid
            }
        );
        assert!(write_all(&android, &[Reply::Started.raw()]));
        // The mapping gets the listener's port; an SMB connection there reaches Android.
        let port = loop {
            if let Some((_, port)) = env.mapper.mapped.lock().unwrap().first() {
                break *port;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let smb = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (server, _) = env.smbd.accept().unwrap();
        let mut magic = [0u8; 4];
        assert!(read_exact(&server, &mut magic));
        assert_eq!(magic, DATA_HELLO);
        assert!(write_all(&smb, b"\xfeSMB"));
        assert!(read_exact(&server, &mut magic));
        assert_eq!(&magic, b"\xfeSMB");
        // Android ends the control connection: unmapped, relays stopped.
        android.shutdown_send();
        worker.join().unwrap();
        let mut b = [0u8; 1];
        assert!(!read_exact(&smb, &mut b), "the relay ended with the session");
    });
    assert_eq!(env.mapper.mapped.lock().unwrap()[0].0, "pw");
    assert_eq!(*env.mapper.unmapped.lock().unwrap(), ["Z:"]);
}

#[test]
fn a_kernel_without_smb_maps_nothing_and_waits() {
    let env = FakeDrive {
        smbd: TcpListener::bind("127.0.0.1:0").unwrap(),
        mapper: FakeMapper::default(),
    };
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &StopToken::never(), &[0; 16], &[0; 12], "pw", &env));
        let mut hello = [0u8; ControlHello::SIZE];
        assert!(read_exact(&android, &mut hello));
        assert!(write_all(&android, &[Reply::NotStarted.raw()]));
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!worker.is_finished(), "kept open: it would be connected again at once");
        android.shutdown_send();
        worker.join().unwrap();
    });
    assert!(env.mapper.mapped.lock().unwrap().is_empty());
}

#[test]
#[ignore = "maps a real network drive letter (NetUseAdd) for this user"]
fn maps_a_real_drive() {
    let _ = NetUseMapper::new(Store::user());
}
