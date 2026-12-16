// WSA-Next © 2026 Marek Wesołowski - wesmar
//! SDP (Bluetooth Core Vol 3 Part B) for classic links, ported from
//! `legacy/src/bluetooth/Sdp.{h,cpp}`: the remote device's service records, as Windows read them
//! from the device, served to Android's SDP client. Attribute values stay in their encoded form
//! (data elements, header included); the server answers Service Search, Service Attribute and
//! Service Search Attribute requests and splits long answers with continuation states.

use std::collections::BTreeMap;

/// A UUID as SDP sends it: most significant byte first.
pub type Uuid128 = [u8; 16];

// Well-known attribute IDs and UUIDs.
pub const RECORD_HANDLE: u16 = 0x0000;
pub const SERVICE_CLASS_ID_LIST: u16 = 0x0001;
pub const PROTOCOL_DESCRIPTOR_LIST: u16 = 0x0004;
pub const BROWSE_GROUP_LIST: u16 = 0x0005;
pub const SERVICE_NAME: u16 = 0x0100;
pub const UUID_L2CAP: u16 = 0x0100;
pub const UUID_RFCOMM: u16 = 0x0003;
pub const UUID_PUBLIC_BROWSE_ROOT: u16 = 0x1002;

// PDU IDs and error codes (Core Vol 3 Part B 4.2 - 4.7).
pub const ERROR_RESPONSE: u8 = 0x01;
pub const SEARCH_REQUEST: u8 = 0x02;
pub const SEARCH_RESPONSE: u8 = 0x03;
pub const ATTRIBUTE_REQUEST: u8 = 0x04;
pub const ATTRIBUTE_RESPONSE: u8 = 0x05;
pub const SEARCH_ATTRIBUTE_REQUEST: u8 = 0x06;
pub const SEARCH_ATTRIBUTE_RESPONSE: u8 = 0x07;
pub const INVALID_RECORD_HANDLE: u16 = 0x0002;
pub const INVALID_SYNTAX: u16 = 0x0003;
pub const INVALID_PDU_SIZE: u16 = 0x0004;
pub const INVALID_CONTINUATION: u16 = 0x0005;

/// Handles are assigned from here upwards.
pub const FIRST_HANDLE: u32 = 0x0001_0000;
/// PDU ID, transaction ID, parameter length.
const PDU_HEADER: usize = 5;
/// L2CAP's minimum MTU.
const MIN_MTU: usize = 48;
/// Continuation state of this server: four bytes, the offset (or index) to go on from, so any
/// size of answer fits. This is its length byte and the offset.
const CONTINUATION_ROOM: usize = 5;

// Data element types.
pub const TYPE_NIL: u8 = 0;
pub const TYPE_UINT: u8 = 1;
pub const TYPE_INT: u8 = 2;
pub const TYPE_UUID: u8 = 3;
pub const TYPE_TEXT: u8 = 4;
pub const TYPE_BOOL: u8 = 5;
pub const TYPE_SEQUENCE: u8 = 6;
pub const TYPE_ALTERNATIVE: u8 = 7;
pub const TYPE_URL: u8 = 8;

fn be16(p: &[u8]) -> u16 {
    u16::from_be_bytes([p[0], p[1]])
}

fn be32(p: &[u8]) -> u32 {
    u32::from_be_bytes([p[0], p[1], p[2], p[3]])
}

/// A 16- or 32-bit UUID on the Bluetooth base UUID.
#[must_use]
pub fn from_short(value: u32) -> Uuid128 {
    let mut u = [
        0, 0, 0, 0, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB,
    ];
    u[..4].copy_from_slice(&value.to_be_bytes());
    u
}

/// A data element of `ty` with a variable-length value (sequences, text).
fn variable(ty: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    if let Ok(n) = u8::try_from(content.len()) {
        out.extend_from_slice(&[(ty << 3) | 5, n]);
    } else if let Ok(n) = u16::try_from(content.len()) {
        out.push((ty << 3) | 6);
        out.extend_from_slice(&n.to_be_bytes());
    } else {
        out.push((ty << 3) | 7);
        out.extend_from_slice(&(content.len() as u32).to_be_bytes());
    }
    out.extend_from_slice(content);
    out
}

// Data elements, encoded with their header.
#[must_use]
pub fn uint8(value: u8) -> Vec<u8> {
    vec![0x08, value]
}

#[must_use]
pub fn uint16(value: u16) -> Vec<u8> {
    let [a, b] = value.to_be_bytes();
    vec![0x09, a, b]
}

#[must_use]
pub fn uint32(value: u32) -> Vec<u8> {
    let mut out = vec![0x0A];
    out.extend_from_slice(&value.to_be_bytes());
    out
}

#[must_use]
pub fn uuid_short(value: u16) -> Vec<u8> {
    let [a, b] = value.to_be_bytes();
    vec![0x19, a, b]
}

#[must_use]
pub fn uuid(value: &Uuid128) -> Vec<u8> {
    let mut out = vec![0x1C];
    out.extend_from_slice(value);
    out
}

#[must_use]
pub fn text(value: &str) -> Vec<u8> {
    variable(TYPE_TEXT, value.as_bytes())
}

#[must_use]
pub fn sequence<T: AsRef<[u8]>>(items: &[T]) -> Vec<u8> {
    let content: Vec<u8> = items.iter().flat_map(|i| i.as_ref().iter().copied()).collect();
    variable(TYPE_SEQUENCE, &content)
}

/// One parsed data element: its type (0 nil, 1 uint, 2 int, 3 UUID, 4 text, 5 bool, 6 sequence,
/// 7 alternative, 8 URL), its value bytes and the size of the whole element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Element<'a> {
    pub ty: u8,
    pub value: &'a [u8],
    pub size: usize,
}

/// The data element at the start of `data`; `None` when it is malformed or truncated.
#[must_use]
pub fn parse(data: &[u8]) -> Option<Element<'_>> {
    let first = *data.first()?;
    let (ty, index) = (first >> 3, first & 0x07);
    if ty > 8 {
        return None;
    }
    let (header, size) = if ty == TYPE_NIL {
        if index != 0 {
            return None;
        }
        (1, 0)
    } else if index <= 4 {
        (1, 1usize << index)
    } else if index == 5 {
        (2, usize::from(*data.get(1)?))
    } else if index == 6 {
        if data.len() < 3 {
            return None;
        }
        (3, usize::from(be16(&data[1..])))
    } else {
        if data.len() < 5 {
            return None;
        }
        (5, be32(&data[1..]) as usize)
    };
    if size > data.len() - header {
        return None;
    }
    Some(Element {
        ty,
        value: &data[header..header + size],
        size: header + size,
    })
}

/// The elements of a sequence's value; `None` when one is malformed.
#[must_use]
pub fn items(mut value: &[u8]) -> Option<Vec<Element<'_>>> {
    let mut out = Vec::new();
    while !value.is_empty() {
        let element = parse(value)?;
        value = &value[element.size..];
        out.push(element);
    }
    Some(out)
}

/// A UUID element's value as 128 bits.
#[must_use]
pub fn to_uuid(element: &Element<'_>) -> Option<Uuid128> {
    if element.ty != TYPE_UUID {
        return None;
    }
    match element.value.len() {
        2 => Some(from_short(u32::from(be16(element.value)))),
        4 => Some(from_short(be32(element.value))),
        16 => element.value.try_into().ok(),
        _ => None,
    }
}

fn collect_uuids(mut data: &[u8], out: &mut Vec<Uuid128>, depth: u32) {
    if depth > 8 {
        return; // nesting this deep is not a real record
    }
    while let Some(element) = parse(data) {
        if let Some(u) = to_uuid(&element) {
            out.push(u);
        }
        if element.ty == TYPE_SEQUENCE || element.ty == TYPE_ALTERNATIVE {
            collect_uuids(element.value, out, depth + 1);
        }
        data = &data[element.size..];
    }
}

/// A protocol descriptor ("sequence: protocol UUID, parameters...") naming RFCOMM: its channel.
fn find_rfcomm(data: &[u8], depth: u32) -> u8 {
    if depth > 4 {
        return 0;
    }
    let Some(items) = items(data) else { return 0 };
    if items.len() >= 2
        && to_uuid(&items[0]) == Some(from_short(u32::from(UUID_RFCOMM)))
        && items[1].ty == TYPE_UINT
        && items[1].value.len() == 1
    {
        return items[1].value[0];
    }
    items
        .iter()
        .filter(|i| i.ty == TYPE_SEQUENCE || i.ty == TYPE_ALTERNATIVE)
        .map(|i| find_rfcomm(i.value, depth + 1))
        .find(|&channel| channel != 0)
        .unwrap_or(0)
}

/// The UUIDs of a service search pattern (1 to 12 of them).
fn pattern(element: &Element<'_>) -> Option<Vec<Uuid128>> {
    if element.ty != TYPE_SEQUENCE {
        return None;
    }
    let items = items(element.value)?;
    if items.is_empty() || items.len() > 12 {
        return None;
    }
    items.iter().map(to_uuid).collect()
}

/// An attribute ID list: single IDs (uint16) and ranges (uint32: first << 16 | last).
fn attribute_ranges(element: &Element<'_>) -> Option<Vec<(u16, u16)>> {
    if element.ty != TYPE_SEQUENCE {
        return None;
    }
    let items = items(element.value)?;
    if items.is_empty() {
        return None;
    }
    items
        .iter()
        .map(|item| match (item.ty, item.value.len()) {
            (TYPE_UINT, 2) => {
                let id = be16(item.value);
                Some((id, id))
            }
            (TYPE_UINT, 4) => {
                let range = be32(item.value);
                Some(((range >> 16) as u16, range as u16))
            }
            _ => None,
        })
        .collect()
}

/// One service record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// Attribute ID -> encoded value.
    pub attributes: BTreeMap<u16, Vec<u8>>,
}

impl Record {
    /// Every UUID in the record's values (what a service search pattern is matched against).
    #[must_use]
    pub fn uuids(&self) -> Vec<Uuid128> {
        let mut out = Vec::new();
        for value in self.attributes.values() {
            collect_uuids(value, &mut out, 0);
        }
        out
    }

    /// The RFCOMM server channel of its protocol descriptor list, 0 when it has none.
    #[must_use]
    pub fn rfcomm_channel(&self) -> u8 {
        let Some(list) = self.attributes.get(&PROTOCOL_DESCRIPTOR_LIST) else {
            return 0;
        };
        match parse(list) {
            Some(e) if e.ty == TYPE_SEQUENCE || e.ty == TYPE_ALTERNATIVE => find_rfcomm(e.value, 0),
            _ => 0,
        }
    }

    fn matches(&self, pattern: &[Uuid128]) -> bool {
        let uuids = self.uuids();
        pattern.iter().all(|u| uuids.contains(u))
    }

    /// The record's attributes in the ranges, as an attribute list (sequence of ID, value pairs).
    fn attribute_list(&self, ranges: &[(u16, u16)]) -> Vec<u8> {
        let mut content = Vec::new();
        for (&id, value) in &self.attributes {
            if ranges.iter().any(|&(first, last)| id >= first && id <= last) {
                content.extend_from_slice(&uint16(id));
                content.extend_from_slice(value);
            }
        }
        variable(TYPE_SEQUENCE, &content)
    }
}

fn response(pdu: u8, transaction: u16, params: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PDU_HEADER + params.len());
    out.push(pdu);
    out.extend_from_slice(&transaction.to_be_bytes());
    out.extend_from_slice(&(params.len() as u16).to_be_bytes());
    out.extend_from_slice(params);
    out
}

fn error(transaction: u16, code: u16) -> Vec<u8> {
    response(ERROR_RESPONSE, transaction, &code.to_be_bytes())
}

fn continuation(rest: &[u8]) -> Option<usize> {
    match rest {
        [] => None,
        [0, ..] => Some(0),
        [4, offset @ ..] if offset.len() >= 4 => Some(be32(offset) as usize),
        _ => None,
    }
}

fn put_continuation(out: &mut Vec<u8>, next: usize, total: usize) {
    if next >= total {
        out.push(0);
    } else {
        out.push(4);
        out.extend_from_slice(&(next as u32).to_be_bytes());
    }
}

fn take_element<'a>(params: &mut &'a [u8]) -> Option<Element<'a>> {
    let data: &'a [u8] = params;
    let e = parse(data)?;
    *params = &data[e.size..];
    Some(e)
}

fn take_u16(params: &mut &[u8]) -> Option<u16> {
    if params.len() < 2 {
        return None;
    }
    let v = be16(params);
    *params = &params[2..];
    Some(v)
}

/// The SDP server of one classic link.
#[derive(Debug, Clone, Default)]
pub struct Server {
    records: Vec<Record>,
}

impl Server {
    /// Handles are assigned here (0x00010000 upwards) and written as attribute 0x0000.
    #[must_use]
    pub fn new(mut records: Vec<Record>) -> Self {
        for (record, handle) in records.iter_mut().zip(FIRST_HANDLE..) {
            record.attributes.insert(RECORD_HANDLE, uint32(handle));
        }
        Self { records }
    }

    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// One SDP request PDU; returns the response PDU. `mtu` is the client's L2CAP MTU: no
    /// answer is longer.
    #[must_use]
    pub fn handle(&self, request: &[u8], mtu: usize) -> Vec<u8> {
        if request.len() < PDU_HEADER {
            return error(0, INVALID_PDU_SIZE);
        }
        let pdu = request[0];
        let transaction = be16(&request[1..]);
        let length = usize::from(be16(&request[3..]));
        if length > request.len() - PDU_HEADER {
            return error(transaction, INVALID_PDU_SIZE);
        }
        let mut params = &request[PDU_HEADER..PDU_HEADER + length];
        let mtu = mtu.max(MIN_MTU);

        if pdu == SEARCH_REQUEST {
            let pattern = take_element(&mut params).and_then(|e| pattern(&e));
            let max_count = take_u16(&mut params);
            let offset = continuation(params);
            let (Some(pattern), Some(max_count), Some(offset)) = (pattern, max_count, offset) else {
                return error(transaction, INVALID_SYNTAX);
            };
            let mut handles: Vec<u32> = (FIRST_HANDLE..)
                .zip(&self.records)
                .filter(|(_, r)| r.matches(&pattern))
                .map(|(h, _)| h)
                .collect();
            handles.truncate(usize::from(max_count));
            if offset > handles.len() {
                return error(transaction, INVALID_CONTINUATION);
            }
            let per_answer = ((mtu - PDU_HEADER - 4 - CONTINUATION_ROOM) / 4).max(1);
            let count = per_answer.min(handles.len() - offset);
            let mut out = Vec::new();
            out.extend_from_slice(&(handles.len() as u16).to_be_bytes());
            out.extend_from_slice(&(count as u16).to_be_bytes());
            for handle in &handles[offset..offset + count] {
                out.extend_from_slice(&handle.to_be_bytes());
            }
            put_continuation(&mut out, offset + count, handles.len());
            return response(SEARCH_RESPONSE, transaction, &out);
        }

        let (full, max_bytes, answer) = if pdu == ATTRIBUTE_REQUEST {
            if params.len() < 4 {
                return error(transaction, INVALID_SYNTAX);
            }
            let handle = be32(params);
            params = &params[4..];
            let max_bytes = take_u16(&mut params);
            let ranges = take_element(&mut params).and_then(|e| attribute_ranges(&e));
            let (Some(max_bytes), Some(ranges)) = (max_bytes, ranges) else {
                return error(transaction, INVALID_SYNTAX);
            };
            let index = handle.wrapping_sub(FIRST_HANDLE) as usize;
            if handle < FIRST_HANDLE || index >= self.records.len() {
                return error(transaction, INVALID_RECORD_HANDLE);
            }
            (
                self.records[index].attribute_list(&ranges),
                max_bytes,
                ATTRIBUTE_RESPONSE,
            )
        } else if pdu == SEARCH_ATTRIBUTE_REQUEST {
            let pattern = take_element(&mut params).and_then(|e| pattern(&e));
            let max_bytes = take_u16(&mut params);
            let ranges = take_element(&mut params).and_then(|e| attribute_ranges(&e));
            let (Some(pattern), Some(max_bytes), Some(ranges)) = (pattern, max_bytes, ranges) else {
                return error(transaction, INVALID_SYNTAX);
            };
            let mut lists = Vec::new();
            for record in self.records.iter().filter(|r| r.matches(&pattern)) {
                let list = record.attribute_list(&ranges);
                if list.len() > 2 {
                    lists.extend_from_slice(&list); // records without such attributes are left out
                }
            }
            (variable(TYPE_SEQUENCE, &lists), max_bytes, SEARCH_ATTRIBUTE_RESPONSE)
        } else {
            return error(transaction, INVALID_SYNTAX);
        };

        let Some(offset) = continuation(params).filter(|&o| o <= full.len()) else {
            return error(transaction, INVALID_CONTINUATION);
        };
        let room = usize::from(max_bytes.max(7)).min(mtu - PDU_HEADER - 2 - CONTINUATION_ROOM);
        let count = room.min(full.len() - offset);
        let mut out = Vec::with_capacity(count + 2 + CONTINUATION_ROOM);
        out.extend_from_slice(&(count as u16).to_be_bytes());
        out.extend_from_slice(&full[offset..offset + count]);
        put_continuation(&mut out, offset + count, full.len());
        response(answer, transaction, &out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serial_port(channel: u8, name: &str) -> Record {
        let mut r = Record::default();
        r.attributes
            .insert(SERVICE_CLASS_ID_LIST, sequence(&[uuid_short(0x1101)]));
        r.attributes.insert(
            PROTOCOL_DESCRIPTOR_LIST,
            sequence(&[
                sequence(&[uuid_short(UUID_L2CAP)]),
                sequence(&[uuid_short(UUID_RFCOMM), uint8(channel)]),
            ]),
        );
        r.attributes
            .insert(BROWSE_GROUP_LIST, sequence(&[uuid_short(UUID_PUBLIC_BROWSE_ROOT)]));
        r.attributes.insert(SERVICE_NAME, text(name));
        r
    }

    fn request(pdu: u8, transaction: u16, params: &[u8]) -> Vec<u8> {
        response(pdu, transaction, params)
    }

    #[test]
    fn element_encoding_and_parsing() {
        assert_eq!(uint16(0x1234), [0x09, 0x12, 0x34]);
        assert_eq!(uint32(1), [0x0A, 0, 0, 0, 1]);
        assert_eq!(text("ab"), [0x25, 2, b'a', b'b']);
        let long = vec![b'x'; 300];
        let encoded = variable(TYPE_TEXT, &long);
        assert_eq!(&encoded[..3], &[0x26, 0x01, 0x2C]);
        assert_eq!(parse(&encoded).unwrap().value.len(), 300);
        let huge = vec![0u8; 70_000];
        let encoded = variable(TYPE_SEQUENCE, &huge);
        assert_eq!(encoded[0], 0x37);
        assert_eq!(parse(&encoded).unwrap().size, 70_005);
        let rfcomm = uuid_short(0x0003);
        let e = parse(&rfcomm).unwrap();
        assert_eq!(to_uuid(&e), Some(from_short(3)));
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x09, 0x12]), None); // truncated uint16
        assert_eq!(parse(&[0x35, 3, 1]), None); // sequence longer than the data
        assert_eq!(parse(&[0x01]), None); // nil with a size index
        assert_eq!(parse(&[0x48]), None); // type 9
        assert_eq!(parse(&[0x00]).unwrap().size, 1);
        assert_eq!(items(&[0x08, 1, 0x09]), None);
    }

    #[test]
    fn record_uuids_and_channel() {
        let r = serial_port(5, "Serial");
        assert_eq!(r.rfcomm_channel(), 5);
        assert!(r.uuids().contains(&from_short(0x1101)));
        assert!(r.uuids().contains(&from_short(u32::from(UUID_RFCOMM))));
        assert_eq!(Record::default().rfcomm_channel(), 0);
    }

    #[test]
    fn service_search_with_continuation() {
        let records: Vec<Record> = (1..=20).map(|c| serial_port(c, "Port")).collect();
        let server = Server::new(records);
        let mut params = sequence(&[uuid_short(0x1101)]);
        params.extend_from_slice(&[0xFF, 0xFF, 0x00]);
        let answer = server.handle(&request(SEARCH_REQUEST, 7, &params), 48);
        assert_eq!(answer[0], SEARCH_RESPONSE);
        assert_eq!(be16(&answer[1..]), 7);
        assert!(answer.len() <= 48);
        let body = &answer[5..];
        assert_eq!(be16(body), 20); // total
        let count = usize::from(be16(&body[2..]));
        assert_eq!(count, 8); // (48 - 5 - 4 - 5) / 4
        assert_eq!(be32(&body[4..]), FIRST_HANDLE);
        let cont = &body[4 + 4 * count..];
        assert_eq!(cont, &[4, 0, 0, 0, 8]);
        // Follow the continuation to the end.
        let mut seen = count;
        let mut cont = cont.to_vec();
        while cont[0] != 0 {
            let mut p = sequence(&[uuid_short(0x1101)]);
            p.extend_from_slice(&[0xFF, 0xFF]);
            p.extend_from_slice(&cont);
            let a = server.handle(&request(SEARCH_REQUEST, 8, &p), 48);
            let b = &a[5..];
            let n = usize::from(be16(&b[2..]));
            assert_eq!(be32(&b[4..]), FIRST_HANDLE + seen as u32);
            seen += n;
            cont = b[4 + 4 * n..].to_vec();
        }
        assert_eq!(seen, 20);
        // No match, maximum count.
        let mut p = sequence(&[uuid_short(0x1234)]);
        p.extend_from_slice(&[0, 5, 0]);
        assert_eq!(
            &server.handle(&request(SEARCH_REQUEST, 1, &p), 672)[5..],
            &[0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn attribute_requests() {
        let server = Server::new(vec![serial_port(3, "Serial"), serial_port(4, "Other")]);
        // Service Attribute: everything of the second record.
        let mut p = (FIRST_HANDLE + 1).to_be_bytes().to_vec();
        p.extend_from_slice(&[0x02, 0x00]);
        p.extend(sequence(&[uint32(0x0000_FFFF)]));
        p.push(0);
        let a = server.handle(&request(ATTRIBUTE_REQUEST, 2, &p), 672);
        assert_eq!(a[0], ATTRIBUTE_RESPONSE);
        let count = usize::from(be16(&a[5..]));
        let list = &a[7..7 + count];
        assert_eq!(a[7 + count], 0); // no continuation
        let parsed = parse(list).unwrap();
        assert_eq!(parsed.size, list.len());
        let attrs = items(parsed.value).unwrap();
        assert_eq!(attrs.len(), 10); // five IDs and values
        assert_eq!(attrs[1].value, &(FIRST_HANDLE + 1).to_be_bytes());
        // Unknown handle.
        let mut p = 5u32.to_be_bytes().to_vec();
        p.extend_from_slice(&[0x02, 0x00]);
        p.extend(sequence(&[uint16(0)]));
        p.push(0);
        assert_eq!(
            server.handle(&request(ATTRIBUTE_REQUEST, 3, &p), 672),
            error(3, INVALID_RECORD_HANDLE)
        );
    }

    #[test]
    fn search_attribute_split_by_max_bytes() {
        let server = Server::new(vec![
            serial_port(3, "Serial port with a long name"),
            serial_port(4, "Other"),
        ]);
        let base = {
            let mut p = sequence(&[uuid_short(0x1101)]);
            p.extend_from_slice(&[0x00, 0x10]); // 16 bytes per answer
            p.extend(sequence(&[uint32(0x0000_FFFF)]));
            p
        };
        let mut joined = Vec::new();
        let mut cont = vec![0u8];
        let mut answers = 0;
        loop {
            let mut p = base.clone();
            p.extend_from_slice(&cont);
            let a = server.handle(&request(SEARCH_ATTRIBUTE_REQUEST, 9, &p), 672);
            assert_eq!(a[0], SEARCH_ATTRIBUTE_RESPONSE);
            let count = usize::from(be16(&a[5..]));
            assert!(count <= 16);
            joined.extend_from_slice(&a[7..7 + count]);
            cont = a[7 + count..].to_vec();
            answers += 1;
            if cont == [0] {
                break;
            }
        }
        assert!(answers > 2);
        let all = parse(&joined).unwrap();
        assert_eq!(all.size, joined.len());
        assert_eq!(items(all.value).unwrap().len(), 2);
        // A continuation beyond the answer.
        let mut p = base.clone();
        p.extend_from_slice(&[4, 0, 1, 0, 0]);
        assert_eq!(
            server.handle(&request(SEARCH_ATTRIBUTE_REQUEST, 1, &p), 672),
            error(1, INVALID_CONTINUATION)
        );
    }

    #[test]
    fn malformed_requests() {
        let server = Server::new(vec![serial_port(1, "x")]);
        assert_eq!(server.handle(&[0x02, 0, 1], 672), error(0, INVALID_PDU_SIZE));
        assert_eq!(server.handle(&[0x02, 0, 1, 0, 9, 0], 672), error(1, INVALID_PDU_SIZE));
        assert_eq!(server.handle(&request(0x09, 4, &[]), 672), error(4, INVALID_SYNTAX));
        assert_eq!(
            server.handle(&request(SEARCH_REQUEST, 4, &[0x35, 0]), 672),
            error(4, INVALID_SYNTAX)
        );
        // 13 UUIDs in a pattern.
        let uuids: Vec<Vec<u8>> = (0..13).map(uuid_short).collect();
        let mut p = sequence(&uuids);
        p.extend_from_slice(&[0, 1, 0]);
        assert_eq!(
            server.handle(&request(SEARCH_REQUEST, 4, &p), 672),
            error(4, INVALID_SYNTAX)
        );
        // Missing continuation state.
        let mut p = sequence(&[uuid_short(0x1101)]);
        p.extend_from_slice(&[0, 1]);
        assert_eq!(
            server.handle(&request(SEARCH_REQUEST, 4, &p), 672),
            error(4, INVALID_SYNTAX)
        );
        // An attribute list with a uint8.
        let mut p = FIRST_HANDLE.to_be_bytes().to_vec();
        p.extend_from_slice(&[0, 100]);
        p.extend(sequence(&[uint8(1)]));
        p.push(0);
        assert_eq!(
            server.handle(&request(ATTRIBUTE_REQUEST, 4, &p), 672),
            error(4, INVALID_SYNTAX)
        );
        assert_eq!(
            server.handle(&request(ATTRIBUTE_REQUEST, 4, &[0, 1]), 672),
            error(4, INVALID_SYNTAX)
        );
    }
}
