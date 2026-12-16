// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Netlink messages (`linux/netlink.h`, `linux/genetlink.h`): building the ones the daemon sends
//! and walking the ones it receives. Numbers are in native order, little-endian on every Android.

/// `sizeof(nlmsghdr)`.
const MESSAGE_HEADER: usize = 16;
/// `sizeof(genlmsghdr)`.
const GENERIC_HEADER: usize = 4;
/// `sizeof(nlattr)`.
const ATTRIBUTE_HEADER: usize = 4;
/// `NLA_TYPE_MASK`: the two highest bits of an attribute's type are flags.
const ATTRIBUTE_TYPE: u16 = 0x3FFF;
/// `NLM_F_REQUEST`.
const REQUEST: u16 = 1;

/// `NLM_F_ACK`: the kernel answers with an [`ERROR`] message, also when there is none.
pub const ACK: u16 = 4;
/// `NLMSG_ERROR`: the answer to a request that asked for one ([`Message::error`]).
pub const ERROR: u16 = 2;
/// `GENL_ID_CTRL`: the family that names the others.
pub const CONTROL: u16 = 0x10;
/// `CTRL_CMD_GETFAMILY`.
pub const GET_FAMILY: u8 = 3;
/// `CTRL_ATTR_FAMILY_ID`.
pub const FAMILY_ID: u16 = 1;
/// `CTRL_ATTR_FAMILY_NAME`.
pub const FAMILY_NAME: u16 = 2;

const fn aligned(size: usize) -> usize {
    size.next_multiple_of(4)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// What a generic netlink message to send is made of; it carries one attribute.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The family's number.
    pub family: u16,
    /// The family's command.
    pub command: u8,
    /// The attribute's type.
    pub attribute: u16,
    /// The attribute's data.
    pub data: &'a [u8],
    /// `NLM_F_*` besides the request's own.
    pub flags: u16,
}

impl Request<'_> {
    /// The message's bytes, `None` when the data does not fit in an attribute.
    pub fn encode(&self, sequence: u32) -> Option<Vec<u8>> {
        let attribute = u16::try_from(ATTRIBUTE_HEADER + self.data.len()).ok()?;
        let length = MESSAGE_HEADER + GENERIC_HEADER + usize::from(attribute);
        let mut out = Vec::with_capacity(length);
        out.extend_from_slice(&(length as u32).to_ne_bytes());
        out.extend_from_slice(&self.family.to_ne_bytes());
        out.extend_from_slice(&(REQUEST | self.flags).to_ne_bytes());
        out.extend_from_slice(&sequence.to_ne_bytes());
        out.extend_from_slice(&[0; 4]); // the sender's port: the kernel knows it
        out.extend_from_slice(&[self.command, 1, 0, 0]); // version 1, of both families used here
        out.extend_from_slice(&attribute.to_ne_bytes());
        out.extend_from_slice(&self.attribute.to_ne_bytes());
        out.extend_from_slice(self.data);
        Some(out)
    }
}

/// One received message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message<'a> {
    /// The family's number, or [`ERROR`] and the like.
    pub family: u16,
    /// The sequence number of the request it answers.
    pub sequence: u32,
    /// What follows its header.
    payload: &'a [u8],
}

impl<'a> Message<'a> {
    /// The messages in what one `recv` gave, up to the first malformed one.
    pub fn all(mut data: &'a [u8]) -> impl Iterator<Item = Self> {
        std::iter::from_fn(move || {
            let length = u32_at(data, 0)? as usize;
            let message = data.get(..length)?;
            let found = Self {
                family: u16_at(message, 4)?,
                sequence: u32_at(message, 8)?,
                payload: message.get(MESSAGE_HEADER..)?,
            };
            data = data.get(aligned(length)..).unwrap_or_default();
            Some(found)
        })
    }

    /// The number an [`ERROR`] message carries: 0, or an `errno` below 0.
    pub fn error(&self) -> Option<i32> {
        u32_at(self.payload, 0).map(|error| error as i32)
    }

    /// The command of a generic netlink message.
    pub fn command(&self) -> Option<u8> {
        self.payload.get(..GENERIC_HEADER)?.first().copied()
    }

    /// The attributes of a generic netlink message (type and data), up to the first malformed one.
    pub fn attributes(&self) -> impl Iterator<Item = (u16, &'a [u8])> {
        let mut data = self.payload.get(GENERIC_HEADER..).unwrap_or_default();
        std::iter::from_fn(move || {
            let length = usize::from(u16_at(data, 0)?);
            let kind = u16_at(data, 2)? & ATTRIBUTE_TYPE;
            let found = data.get(ATTRIBUTE_HEADER..length)?;
            data = data.get(aligned(length)..).unwrap_or_default();
            Some((kind, found))
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// xorshift64*: random bytes for the robustness tests, the same at every run.
    pub(crate) struct Random(u64);

    impl Random {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }

        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 8
        }

        pub(crate) fn bytes(&mut self, max: u64) -> Vec<u8> {
            let n = self.next() % (max + 1);
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    fn request(data: &[u8]) -> Vec<u8> {
        let request = Request {
            family: 0x1C,
            command: 4,
            attribute: 4,
            data,
            flags: ACK,
        };
        request.encode(7).unwrap()
    }

    #[test]
    fn builds_what_the_kernel_reads() {
        let message = request(b"abc");
        assert_eq!(
            message,
            [27, 0, 0, 0, 0x1C, 0, 5, 0, 7, 0, 0, 0, 0, 0, 0, 0, 4, 1, 0, 0, 7, 0, 4, 0, b'a', b'b', b'c']
        );
        let long = vec![0; 0x1_0000];
        assert!(Request {
            family: 0,
            command: 0,
            attribute: 0,
            data: &long,
            flags: 0
        }
        .encode(1)
        .is_none());
    }

    #[test]
    fn reads_messages_and_attributes() {
        let mut stream = request(b"abc");
        stream.push(0); // aligned
        stream.extend(request(b"defg"));
        let found: Vec<_> = Message::all(&stream).collect();
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].family, found[0].sequence, found[0].command()),
            (0x1C, 7, Some(4))
        );
        assert_eq!(found[0].attributes().collect::<Vec<_>>(), [(4, &b"abc"[..])]);
        assert_eq!(found[1].attributes().collect::<Vec<_>>(), [(4, &b"defg"[..])]);
        // The last one may come without its padding.
        assert_eq!(Message::all(&request(b"abc")).count(), 1);
    }

    #[test]
    fn several_attributes_with_flags() {
        let payload = [1, 2, 0, 0, 5, 0, 1, 0x80, 9, 0, 0, 0, 4, 0, 2, 0, 6, 0, 3, 0x40, 8, 8];
        let message = Message {
            family: CONTROL,
            sequence: 0,
            payload: &payload,
        };
        let found: Vec<_> = message.attributes().collect();
        assert_eq!(found, [(1, &[9][..]), (2, &[][..]), (3, &[8, 8][..])]);
    }

    #[test]
    fn malformed_lengths_end_the_walk() {
        let good = request(b"abc");
        for length in [0u32, 1, 15, 28, u32::MAX] {
            let mut bad = good.clone();
            bad[..4].copy_from_slice(&length.to_ne_bytes());
            assert_eq!(Message::all(&bad).count(), 0, "{length}");
        }
        for length in [0u16, 3, 8, u16::MAX] {
            let mut bad = good.clone();
            bad[20..22].copy_from_slice(&length.to_ne_bytes());
            assert_eq!(Message::all(&bad).next().unwrap().attributes().count(), 0, "{length}");
        }
        for n in 0..good.len() {
            assert_eq!(Message::all(&good[..n]).count(), 0);
        }
        let short = Message {
            family: ERROR,
            sequence: 0,
            payload: &[1, 2, 3],
        };
        assert_eq!(
            (short.error(), short.command(), short.attributes().count()),
            (None, None, 0)
        );
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut random = Random::new(1);
        for _ in 0..20_000 {
            let mut data = random.bytes(80);
            if let Some(length) = data.get_mut(..4) {
                length.copy_from_slice(&(16 + random.next() as u32 % 70).to_ne_bytes());
            }
            for message in Message::all(&data) {
                let _ = (message.error(), message.command(), message.attributes().count());
            }
        }
    }
}
