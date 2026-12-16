// WSA-Next © 2026 Marek Wesołowski - wesmar
#include "NciController.h"
#include <algorithm>
#include <utility>

namespace WN::Nfc {
namespace {

constexpr std::uint8_t kCore = 0, kRf = 1, kNfcee = 2;
constexpr std::uint8_t kOk = 0, kRejected = 1, kNotInitialized = 4, kSyntax = 5,
                       kUnknownGid = 7, kUnknownOid = 8, kInvalid = 9, kTooBig = 10, kNotSupported = 11;
constexpr std::uint8_t kMore = 0x10, kCmd = 0x20, kRsp = 0x40, kNtf = 0x60;
constexpr std::uint8_t kRfConnection = 0, kLoopConnection = 2, kPayload = 255, kCredits = 1;
constexpr std::uint8_t kFrame = 1, kIsoDep = 2, kType2Protocol = 2, kIsoDepProtocol = 4;
constexpr std::size_t kMaxControl = 1024;
constexpr std::uint8_t kPollA = 0, kPollB = 1;

}  // namespace

Controller::Controller(Send send, Transmit transmit) : m_send(std::move(send)), m_transmit(std::move(transmit)) {
    ResetConfig();
}

void Controller::Emit(std::uint8_t header, std::uint8_t oid, std::span<const std::uint8_t> payload) {
    do {
        const auto count = std::min<std::size_t>(payload.size(), kPayload);
        const auto first = static_cast<std::uint8_t>(header | (count < payload.size() ? kMore : 0));
        Bytes frame{first, oid, static_cast<std::uint8_t>(count)};
        const auto part = payload.first(count);
        frame.insert(frame.end(), part.begin(), part.end());
        m_send(std::move(frame));
        payload = payload.subspan(count);
    } while (!payload.empty());
}

void Controller::Reply(std::uint8_t gid, std::uint8_t oid, Bytes payload) {
    Emit(static_cast<std::uint8_t>(kRsp | gid), oid, payload);
}

void Controller::Notify(std::uint8_t gid, std::uint8_t oid, Bytes payload) {
    Emit(static_cast<std::uint8_t>(kNtf | gid), oid, payload);
}

void Controller::ClearRf() {
    m_data[0].clear();
    m_discard[0] = false;
}

void Controller::ResetConfig() {
    m_config = {};
    m_config[0] = Bytes{0xf4, 0x01};  // TOTAL_DURATION, in ms (NCI little endian)
}

void Controller::Activate() {
    if (m_rf != Rf::Discovering || !m_tag || m_reselect) return;
    const bool type2 = m_tag->protocol == Protocol::Type2;
    // PC/SC gives APDUs and an optional UID, not the original SENS/SEL/ATS exchanges.
    // Use the NFC-A representation unless discovery has requested ISO-DEP over NFC-B only.
    const auto mode = m_pollA ? kPollA : kPollB;
    // The Frame interface is implicit for Type 2; Android's DISCOVER_MAP only lists ISO-DEP.
    if (type2 ? !m_pollA : (!m_pollA && !m_pollB) || !m_isoDepMapped) return;
    Bytes tech;
    if (mode == kPollA) {
        // SENS_RES (ATQA) bits 8-7 give the UID size: single (4 bytes), double (7), triple (10).
        const auto size = m_tag->uid.size();
        tech = {static_cast<std::uint8_t>(size == 10 ? 0x84 : size == 7 ? 0x44 : 0x04), 0,
                static_cast<std::uint8_t>(size)};
        tech.insert(tech.end(), m_tag->uid.begin(), m_tag->uid.end());
        tech.insert(tech.end(), {1, static_cast<std::uint8_t>(type2 ? 0 : 0x20)});
    } else {
        // SENSB_RES (12 bytes); use the actual four-byte PUPI if the reader reported it.
        tech = {12, 0x50, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x81, 0x81};
        if (m_tag->uid.size() == 4) std::copy(m_tag->uid.begin(), m_tag->uid.end(), tech.begin() + 2);
    }
    Bytes message{1, type2 ? kFrame : kIsoDep, static_cast<std::uint8_t>(m_tag->protocol), mode,
                  kPayload, kCredits, static_cast<std::uint8_t>(tech.size())};
    message.insert(message.end(), tech.begin(), tech.end());
    message.insert(message.end(), {mode, 0, 0});
    if (!type2 && mode == kPollB) message.insert(message.end(), {2, 1, 0});  // ATTRIB response
    else message.push_back(type2 ? 0 : 1);
    if (!type2 && mode == kPollA) message.push_back(0);  // no ATS supplied by PC/SC
    m_rf = Rf::Active;
    Notify(kRf, 5, std::move(message));
}

void Controller::Card(std::optional<Tag> tag) {
    if (m_rf == Rf::Active || m_rf == Rf::Sleeping) {
        ClearRf();
        m_rf = Rf::Discovering;
        Notify(kRf, 6, {3, 2});  // discovery, RF link loss
    }
    m_tag = std::move(tag);
    m_reselect = false;
    Activate();
}

void Controller::ObserveRf(std::span<const std::uint8_t> p) {
    if (p.size() < 4 || p[0] != (kNtf | kRf)) return;
    if (p[1] == 5) m_rf = Rf::Active;
    if (p[1] == 6) {
        ClearRf();
        m_rf = p[3] == 0 ? Rf::Idle : p[3] == 3 ? Rf::Discovering : Rf::Sleeping;
    }
}

std::vector<Bytes> Controller::SyncPackets() const {
    if (!m_initialized) return {};
    std::vector<Bytes> packets{{kCmd, 0, 1, 1}, {kCmd, 1, 2, 0, 0}};
    // Replay the configuration in bounded SET_CONFIG commands, and avoid sending the default
    // parameters which are already set by CORE_RESET.
    auto addConfig = [&](std::span<const std::uint8_t> payload) {
        while (!payload.empty()) {
            const auto part = payload.first(std::min<std::size_t>(payload.size(), kPayload));
            const auto more = part.size() < payload.size() ? kMore : 0;
            Bytes frame{static_cast<std::uint8_t>(kCmd | more), 2, static_cast<std::uint8_t>(part.size())};
            frame.insert(frame.end(), part.begin(), part.end());
            packets.push_back(std::move(frame));
            payload = payload.subspan(part.size());
        }
    };
    Bytes config{0};
    for (std::size_t id = 0; id < m_config.size(); ++id) {
        if (!m_config[id] || (id == 0 && *m_config[id] == Bytes{0xf4, 0x01})) continue;
        const auto& value = *m_config[id];
        if (config.size() + 2 + value.size() > kMaxControl) {
            addConfig(config);
            config = {0};
        }
        ++config[0];
        config.insert(config.end(), {static_cast<std::uint8_t>(id), static_cast<std::uint8_t>(value.size())});
        config.insert(config.end(), value.begin(), value.end());
    }
    if (config[0]) addConfig(config);
    Bytes map{static_cast<std::uint8_t>(kCmd | kRf), 0, 1, 0};
    if (m_isoDepMapped) map.insert(map.end(), {kIsoDepProtocol, 1, kIsoDep});
    map[2] = static_cast<std::uint8_t>(map.size() - 3);
    map[3] = static_cast<std::uint8_t>((map.size() - 4) / 3);
    packets.push_back(std::move(map));
    if (m_loopback) packets.push_back({kCmd, 4, 2, 1, 0});
    if (m_rf == Rf::Discovering && !m_discovery.empty()) packets.push_back(m_discovery);
    return packets;
}

void Controller::Packet(std::span<const std::uint8_t> packet) {
    if (packet.size() < kHeaderSize || packet.size() != kHeaderSize + packet[2]) return;
    const auto type = packet[0] & 0xe0;
    const auto id = static_cast<std::uint8_t>(packet[0] & 0x0f);
    const bool more = (packet[0] & kMore) != 0;
    const auto payload = packet.subspan(kHeaderSize);
    if (type == 0) {
        Data(id, more, payload);
    } else if (type == kCmd) {
        const auto oid = static_cast<std::uint8_t>(packet[1] & 0x3f);
        const unsigned key = (static_cast<unsigned>(id) << 6) | oid;
        if (m_commandId && *m_commandId != key) {
            m_commandId.reset();
            m_command.clear();
        }
        if (m_command.size() + payload.size() > kMaxControl) {
            m_commandId.reset();
            m_command.clear();
            Reply(id, oid, {kTooBig});
        } else if (more || m_commandId) {
            m_command.insert(m_command.end(), payload.begin(), payload.end());
            if (more) m_commandId = key;
            else {
                m_commandId.reset();
                auto assembled = std::exchange(m_command, {});
                Command(id, oid, assembled);
            }
        } else {
            Command(id, oid, payload);
        }
    }
}

void Controller::Command(std::uint8_t gid, std::uint8_t oid, std::span<const std::uint8_t> p) {
    const auto status = [&](std::uint8_t code) { Reply(gid, oid, {code}); };
    if (gid == kCore && oid == 0) {  // CORE_RESET
        if (p.size() != 1 || p[0] > 1) return status(kSyntax);
        if (p[0] == 1) ResetConfig();
        m_rf = Rf::Idle;
        m_discovery.clear();
        m_initialized = m_loopback = m_reselect = m_pollA = m_pollB = m_isoDepMapped = false;
        m_data = {};
        m_discard = {};
        status(kOk);
        Notify(kCore, 0, {2, p[0], 0x20, 0, 0});  // reset command, NCI 2.0, no vendor info
        return;
    }
    if (gid == kCore && oid == 1) {  // CORE_INIT
        if (p.size() != 2) return status(kSyntax);
        m_initialized = true;
        // Features, one dynamic connection, no routing/HCI/NFC-V, Frame and ISO-DEP.
        Reply(gid, oid, {kOk, 0, 0, 0, 0, 1, 0, 0, kPayload, 0, 0, 0, 0, 2, kFrame, 0, kIsoDep, 0});
        return;
    }
    if (!m_initialized) return status(kNotInitialized);

    if (gid == kCore) {
        switch (oid) {
        case 2: {  // CORE_SET_CONFIG: parse the entire list before applying any changes.
            if (p.empty()) return status(kSyntax);
            const auto count = p.front();
            auto left = p.subspan(1);
            for (unsigned i = 0; i < count; ++i) {
                if (left.size() < 2 || left.size() < 2u + left[1]) return status(kSyntax);
                left = left.subspan(2u + left[1]);
            }
            if (!left.empty()) return status(kSyntax);
            std::size_t offset = 1;
            for (unsigned i = 0; i < count; ++i) {
                const auto param = p[offset++];
                const auto size = p[offset++];
                const auto value = p.subspan(offset, size);
                m_config[param] = Bytes(value.begin(), value.end());
                offset += size;
            }
            return Reply(gid, oid, {kOk, 0});
        }
        case 3: {  // CORE_GET_CONFIG
            if (p.empty() || p.size() != 1u + p[0]) return status(kSyntax);
            Bytes missing{kInvalid, 0};
            Bytes values{kOk, p[0]};
            for (auto param : p.subspan(1)) {
                const auto& value = m_config[param];
                if (!value) {
                    ++missing[1];
                    missing.push_back(param);
                } else if (values.size() + 2 + value->size() <= kMaxControl) {
                    values.insert(values.end(), {param, static_cast<std::uint8_t>(value->size())});
                    values.insert(values.end(), value->begin(), value->end());
                } else {
                    return status(kTooBig);
                }
            }
            return Reply(gid, oid, missing[1] ? std::move(missing) : std::move(values));
        }
        case 4:  // CORE_CONN_CREATE: the RF link has static Conn ID 0, no secure elements.
            if (p.size() < 2) return status(kSyntax);
            if (p[0] != 1) return status(kNotSupported);
            if (p.size() != 2 || p[1] != 0) return status(kSyntax);
            if (m_loopback) return status(kRejected);
            m_loopback = true;
            return Reply(gid, oid, {kOk, kPayload, kCredits, kLoopConnection});
        case 5:  // CORE_CONN_CLOSE
            if (p.size() != 1) return status(kSyntax);
            if (p[0] != kLoopConnection || !m_loopback) return status(kInvalid);
            m_loopback = false;
            m_data[1].clear();
            m_discard[1] = false;
            return status(kOk);
        case 9:  // CORE_SET_POWER_SUB_STATE: no hardware power state; discovery gates RF.
            return status(p.size() == 1 ? kOk : kSyntax);
        default: return status(kUnknownOid);
        }
    }

    if (gid == kRf) {
        switch (oid) {
        case 0: {  // RF_DISCOVER_MAP; only poll mappings that this controller supports.
            if (p.empty() || p.size() != 1u + 3u * p[0]) return status(kSyntax);
            bool isoDepMapped = false;
            for (std::size_t i = 1; i < p.size(); i += 3) {
                if ((p[i + 1] & 1) == 0) continue;
                if (p[i] == kType2Protocol && p[i + 2] != kFrame) return status(kNotSupported);
                if (p[i] == kIsoDepProtocol && p[i + 2] == kIsoDep) isoDepMapped = true;
            }
            m_isoDepMapped = isoDepMapped;
            return status(kOk);
        }
        case 1:  // RF_SET_LISTEN_MODE_ROUTING: no listen routing, accept only an empty table.
            return status(p.size() >= 2 && p[1] == 0 ? kOk : kNotSupported);
        case 2:  // RF_GET_LISTEN_MODE_ROUTING
            status(kOk);
            return Notify(kRf, oid, {0, 0});
        case 3:  // RF_DISCOVER
            if (p.empty() || p.size() != 1u + 2u * p[0]) return status(kSyntax);
            if (m_rf != Rf::Idle) return status(kRejected);
            m_pollA = m_pollB = false;
            for (std::size_t i = 1; i < p.size(); i += 2) {
                if (p[i] == kPollA) m_pollA = true;
                if (p[i] == kPollB) m_pollB = true;
            }
            m_reselect = false;
            m_rf = Rf::Discovering;
            m_discovery = {static_cast<std::uint8_t>(kCmd | kRf), 3, 0, 0};
            if (m_pollA) m_discovery.insert(m_discovery.end(), {kPollA, 1});
            if (m_pollB) m_discovery.insert(m_discovery.end(), {kPollB, 1});
            m_discovery[2] = static_cast<std::uint8_t>(m_discovery.size() - 3);
            m_discovery[3] = static_cast<std::uint8_t>((m_discovery.size() - 4) / 2);
            status(kOk);
            return Activate();
        case 4:  // RF_DISCOVER_SELECT after sleep, for the one endpoint exposed here.
            if (p.size() != 3 || p[0] != 1) return status(kSyntax);
            if (m_rf != Rf::Sleeping || !m_tag || p[1] != static_cast<std::uint8_t>(m_tag->protocol) ||
                p[2] != (m_tag->protocol == Protocol::Type2 ? kFrame : kIsoDep)) return status(kRejected);
            m_rf = Rf::Discovering;
            m_reselect = false;
            status(kOk);
            return Activate();
        case 6: {  // RF_DEACTIVATE
            if (p.size() != 1 || p[0] > 3) return status(kSyntax);
            if ((p[0] == 1 || p[0] == 2) && m_rf != Rf::Active) return status(kRejected);
            const bool notify = m_rf == Rf::Active || m_rf == Rf::Sleeping;
            ClearRf();
            m_rf = p[0] == 0 ? Rf::Idle : p[0] == 3 ? Rf::Discovering : Rf::Sleeping;
            // After deselect-to-discovery wait for an actual removal instead of instantly
            // selecting the same card and making Android enter a deactivate/activate loop.
            m_reselect = p[0] == 3 && m_tag.has_value();
            status(kOk);
            if (notify) Notify(kRf, 6, {p[0], 0});
            return;
        }
        case 16:  // RF_ISO_DEP_NAK_PRESENCE: the event-driven reader already knows presence.
            if (!p.empty()) return status(kSyntax);
            if (m_rf != Rf::Active || !m_tag || m_tag->protocol != Protocol::IsoDep) return status(kRejected);
            status(kOk);
            return Notify(kRf, oid, {kOk});  // AOSP uses the notification byte as NFC_STATUS
        default: return status(kUnknownOid);
        }
    }
    if (gid == kNfcee && oid == 0) return Reply(gid, oid, {kOk, 0});  // no NFCEE
    status(gid > kNfcee ? kUnknownGid : kUnknownOid);
}

void Controller::Data(std::uint8_t cid, bool more, std::span<const std::uint8_t> p) {
    const bool loop = cid == kLoopConnection && m_loopback;
    if (!loop && (cid != kRfConnection || m_rf != Rf::Active || !m_tag)) {
        return Notify(kCore, 8, {kRejected, cid});  // CORE_INTERFACE_ERROR
    }
    Notify(kCore, 6, {1, cid, 1});  // return every fragment's credit, including PBF=1
    const auto index = loop ? 1u : 0u;
    auto& data = m_data[index];
    if (m_discard[index] || data.size() + p.size() > kMaxApdu) {
        data.clear();
        m_discard[index] = more;
        if (!more) Notify(kCore, 8, {kTooBig, cid});
        return;
    }
    data.insert(data.end(), p.begin(), p.end());
    if (more) return;
    const auto request = std::exchange(data, {});
    if (loop) return Emit(cid, 0, request);
    if (m_tag->protocol == Protocol::IsoDep) {
        // Class FF is PC/SC's reader-command namespace. Only the bridge itself issues
        // such commands; an Android ISO-DEP app should reach the card, not the reader.
        if (!request.empty() && request[0] == 0xff) return Emit(cid, 0, Bytes{0x6e, 0});
        if (request.size() >= 4 && m_transmit) {
            if (auto result = m_transmit(request)) return Emit(cid, 0, *result);
        }
        return Notify(kCore, 8, {0xb0, cid});  // RF_TRANSMISSION_ERR
    }
    const bool read = request.size() == 2 && request[0] == 0x30;
    const bool write = request.size() == 6 && request[0] == 0xa2;
    if (m_transmit && (read || write)) {
        Bytes apdu{0xff, static_cast<std::uint8_t>(read ? 0xb0 : 0xd6), 0, request[1],
                   static_cast<std::uint8_t>(read ? 16 : 4)};
        if (write) apdu.insert(apdu.end(), request.begin() + 2, request.end());
        if (auto r = m_transmit(apdu); r && r->size() == (read ? 18u : 2u) &&
            (*r)[r->size() - 2] == 0x90 && r->back() == 0) {
            if (write) return Emit(cid, 0, Bytes{0x0a, 0x14});  // 4-bit ACK and NCI Frame status
            r->resize(17);
            r->back() = kOk;  // 16 bytes, followed by NCI Frame status (not APDU SW1/SW2)
            return Emit(cid, 0, *r);
        }
    }
    Emit(cid, 0, Bytes{0, 0x14});  // 4-bit NAK
}

}  // namespace WN::Nfc
