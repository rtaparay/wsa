// WSA-Next © 2026 Marek Wesołowski - wesmar
// The reader/writer subset of NCI 2.0. No PC/SC, sockets or threads in the controller.
#pragma once
#include <array>
#include <cstdint>
#include <functional>
#include <optional>
#include <span>
#include <vector>

namespace WN::Nfc {

using Bytes = std::vector<std::uint8_t>;
inline constexpr std::size_t kHeaderSize = 3, kMaxPacket = kHeaderSize + 255, kMaxApdu = 261;

enum class Protocol : std::uint8_t { Type2 = 2, IsoDep = 4 };
struct Tag {
    Protocol protocol;
    Bytes uid;
};

class Controller {
public:
    using Send = std::function<void(Bytes)>;
    using Transmit = std::function<std::optional<Bytes>(std::span<const std::uint8_t>)>;
    explicit Controller(Send send, Transmit transmit = {});

    void Packet(std::span<const std::uint8_t> packet);
    // Called with a fresh observation on physical arrival/removal, even outside discovery.
    void Card(std::optional<Tag> tag);
    // The guest's idle controller mirrors RF state while the host is connected. On attach,
    // prime the host's fresh controller with the NFC stack's current configuration.
    void ObserveRf(std::span<const std::uint8_t> notification);
    std::vector<Bytes> SyncPackets() const;

private:
    enum class Rf { Idle, Discovering, Active, Sleeping };
    void Emit(std::uint8_t header, std::uint8_t oid, std::span<const std::uint8_t> payload);
    void Reply(std::uint8_t gid, std::uint8_t oid, Bytes payload);
    void Notify(std::uint8_t gid, std::uint8_t oid, Bytes payload);
    void Command(std::uint8_t gid, std::uint8_t oid, std::span<const std::uint8_t> payload);
    void Data(std::uint8_t cid, bool more, std::span<const std::uint8_t> payload);
    void Activate();
    void ClearRf();
    void ResetConfig();

    Send m_send;
    Transmit m_transmit;
    Rf m_rf = Rf::Idle;
    bool m_initialized = false, m_loopback = false, m_pollA = false, m_pollB = false, m_reselect = false;
    bool m_isoDepMapped = false;
    std::optional<Tag> m_tag;
    Bytes m_command;
    Bytes m_discovery;
    std::optional<unsigned> m_commandId;
    std::array<std::optional<Bytes>, 256> m_config;
    std::array<Bytes, 2> m_data;
    std::array<bool, 2> m_discard{};
};

}  // namespace WN::Nfc
