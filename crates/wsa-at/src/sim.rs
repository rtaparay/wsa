// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The SIM files Android reads through `AT+CRSM` (port of `legacy/src/telephony/SimCard.cpp`).
//!
//! Windows does not give raw access to the card, so the bridge serves a small USIM: the file
//! layouts (FCP templates) of the Android emulator's test card (Cuttlefish modem simulator,
//! `iccprofile_for_sim0.xml`, Apache 2.0) with the real card's ICCID and the length of its MNC.
//! Files it does not have answer "file not found" (6A82), as a card does.

/// 27.007 `AT+CRSM` commands (ETSI TS 102 221 instruction bytes).
pub mod command {
    /// READ BINARY (B0).
    pub const READ_BINARY: i32 = 176;
    /// READ RECORD (B2).
    pub const READ_RECORD: i32 = 178;
    /// GET RESPONSE (C0).
    pub const GET_RESPONSE: i32 = 192;
    /// UPDATE BINARY (D6).
    pub const UPDATE_BINARY: i32 = 214;
    /// UPDATE RECORD (DC).
    pub const UPDATE_RECORD: i32 = 220;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Structure {
    Transparent,
    LinearFixed,
}

/// A file of the served USIM: its FCP template (the GET RESPONSE data) and its content. Linear
/// fixed files answer every record with `content`. The test card's fake numbers (MSISDN, voice
/// mail, forbidden networks) are left out: empty records, as on a card that has none.
struct File {
    id: i32,
    structure: Structure,
    fcp: &'static str,
    content: &'static str,
    records: i32, // linear fixed only
}

const EMPTY_28: &str = "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";

const EF_DIR: i32 = 0x2F00;
const EF_ICCID: i32 = 0x2FE2;
const EF_AD: i32 = 0x6FAD;

const FILES: &[File] = &[
    // EF_DIR: the card's applications (CSIM and USIM).
    File {
        id: EF_DIR,
        structure: Structure::LinearFixed,
        fcp: "621A8205422100300483022F008A01058B032F0601800200C08801F0",
        content: "",
        records: 4,
    },
    // EF_ICCID: content from the real card.
    File {
        id: EF_ICCID,
        structure: Structure::Transparent,
        fcp: "62178202412183022FE28A01058B032F06038002000A880110",
        content: "",
        records: 0,
    },
    // EF_PL: no preferred languages.
    File {
        id: 0x2F05,
        structure: Structure::Transparent,
        fcp: "62178202412183022F058A01058B032F060280020004880128",
        content: "FFFFFFFF",
        records: 0,
    },
    // EF_MSISDN: no number stored (Android lets the person enter theirs).
    File {
        id: 0x6F40,
        structure: Structure::LinearFixed,
        fcp: "621982054221001C0283026F408A01058B036F0605800200388800",
        content: EMPTY_28,
        records: 1,
    },
    // EF_MBI, EF_MBDN: no voice mail.
    File {
        id: 0x6FC9,
        structure: Structure::LinearFixed,
        fcp: "62198205422100050183026FC98A01058B036F0602800200058800",
        content: "0000000000",
        records: 1,
    },
    File {
        id: 0x6FC7,
        structure: Structure::LinearFixed,
        fcp: "621982054221001C0283026F408A01058B036F06058002003E8800",
        content: EMPTY_28,
        records: 1,
    },
    // EF_AD: content from the real operator (the length of its MNC).
    File {
        id: EF_AD,
        structure: Structure::Transparent,
        fcp: "62178202412183026FAD8A01058B036F060180020004880118",
        content: "",
        records: 0,
    },
    // EF_MWIS: no message waiting.
    File {
        id: 0x6FCA,
        structure: Structure::LinearFixed,
        fcp: "62198205422100050183026FCA8A01058B036F060E800200058800",
        content: "0000000000",
        records: 1,
    },
    // EF_FPLMN: no forbidden networks.
    File {
        id: 0x6F7B,
        structure: Structure::Transparent,
        fcp: "621C8202412183026F7BA5038001718A01058B036F06038002001E880168",
        content: "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
        records: 0,
    },
    // EF_FDN: no fixed dialing numbers.
    File {
        id: 0x6F3B,
        structure: Structure::LinearFixed,
        fcp: "621982054221001C0A83026F3B8A01058B036F0605800201188800",
        content: EMPTY_28,
        records: 10,
    },
];

/// 6A82: file not found.
pub const NOT_FOUND: &str = "+CRSM: 106,130";
/// 6A83: record not found.
pub const NO_RECORD: &str = "+CRSM: 106,131";

/// EF_DIR records: the CSIM and USIM application templates, then unused ones.
const DIR_RECORDS: [&str; 2] = [
    "61184F10A0000003431002FF86FF0389FFFFFFFF50044353494DFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
    "61184F10A0000000871002FF86FF0389FFFFFFFF50045553494DFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
];
const DIR_UNUSED: &str =
    "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";

/// The served USIM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimCard {
    iccid_bcd: String, // EF_ICCID content: the digits nibble-swapped, padded with F
    mnc_length: u32,
}

impl SimCard {
    /// `iccid`: digits as on the card; `mnc_length`: 2 or 3 (from the operator's MCC + MNC);
    /// anything but 3 is taken as 2.
    #[must_use]
    pub fn new(iccid: &str, mnc_length: u32) -> Self {
        // TS 102 221: ICCID digits in BCD, each byte's nibbles swapped; padded with F.
        let mut digits: Vec<u8> = iccid.as_bytes().to_vec();
        if digits.len() % 2 == 1 {
            digits.push(b'F');
        }
        let mut swapped = Vec::with_capacity(digits.len());
        for pair in digits.as_chunks::<2>().0 {
            swapped.push(pair[1]);
            swapped.push(pair[0]);
        }
        Self {
            iccid_bcd: String::from_utf8_lossy(&swapped).into_owned(),
            mnc_length: if mnc_length == 3 { 3 } else { 2 },
        }
    }

    /// `AT+CRSM=<command>,<fileid>,<p1>,<p2>,<p3>[,<data>]`: the `+CRSM: <sw1>,<sw2>[,<data>]`
    /// line. `p2` and `p3` are not used (whole files and records are answered).
    #[must_use]
    pub fn command(&self, command: i32, file_id: i32, p1: i32, _p2: i32, _p3: i32) -> String {
        let Some(file) = FILES.iter().rev().find(|f| f.id == file_id) else {
            return NOT_FOUND.to_owned();
        };
        match command {
            command::GET_RESPONSE => format!("+CRSM: 144,0,{}", file.fcp),
            command::READ_BINARY => {
                if file.structure != Structure::Transparent {
                    return NOT_FOUND.to_owned();
                }
                match file_id {
                    EF_ICCID => format!("+CRSM: 144,0,{}", self.iccid_bcd),
                    EF_AD => format!("+CRSM: 144,0,000000{:02X}", self.mnc_length),
                    _ => format!("+CRSM: 144,0,{}", file.content),
                }
            }
            command::READ_RECORD => {
                if file.structure != Structure::LinearFixed {
                    return NOT_FOUND.to_owned();
                }
                if p1 < 1 || p1 > file.records {
                    return NO_RECORD.to_owned();
                }
                if file_id == EF_DIR {
                    let record = usize::try_from(p1 - 1)
                        .ok()
                        .and_then(|i| DIR_RECORDS.get(i))
                        .copied()
                        .unwrap_or(DIR_UNUSED);
                    return format!("+CRSM: 144,0,{record}");
                }
                format!("+CRSM: 144,0,{}", file.content)
            }
            // Accepted and forgotten: nothing is written to the real card.
            command::UPDATE_BINARY | command::UPDATE_RECORD => "+CRSM: 144,0".to_owned(),
            _ => NOT_FOUND.to_owned(),
        }
    }
}
