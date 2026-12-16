// WSA-Next © 2026 Marek Wesołowski - wesmar
// An idle NFC controller when Windows is not connected; the same NCI controller on Windows
// takes over the RF link through PC/SC when the connection appears.
#define LOG_TAG "android.hardware.nfc.wsa"

#include "NciController.h"

#include <aidl/android/hardware/nfc/BnNfc.h>
#include <android-base/unique_fd.h>
#include <android/binder_manager.h>
#include <android/binder_process.h>
#include <log/log.h>
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <linux/vm_sockets.h>
#include <unistd.h>

#include <atomic>
#include <cerrno>
#include <cstring>
#include <deque>
#include <mutex>
#include <thread>
#include <utility>

namespace WN::Nfc {
namespace {

namespace Hal = ::aidl::android::hardware::nfc;
using android::base::unique_fd;
using ndk::ScopedAStatus;
constexpr unsigned kPort = 0x57534e46;  // "WSNF", raw NCI packets
constexpr std::size_t kMaxQueue = 128;
constexpr std::uint8_t kTypeMask = 0xe0, kPbf = 0x10, kCmd = 0x20, kRsp = 0x40, kNtf = 0x60;

struct Header {
    std::uint8_t first;
    std::uint8_t oid;
    bool operator==(const Header&) const = default;
};

Header Of(const Bytes& p) { return {p[0], p[1]}; }

unique_fd Listen() {
    unique_fd listener(socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0));
    sockaddr_vm address{};
    address.svm_family = AF_VSOCK;
    address.svm_cid = VMADDR_CID_ANY;
    address.svm_port = kPort;
    if (!listener.ok() || bind(listener.get(), reinterpret_cast<const sockaddr*>(&address), sizeof(address)) < 0 ||
        listen(listener.get(), 1) < 0) {
        ALOGE("Cannot listen on NFC vsock port: %s", strerror(errno));
        return {};
    }
    return listener;
}

enum class Op { Open, Close, CoreInitialized, PreDiscover, PowerCycle, Write, ClientDied };
struct Request {
    Op op;
    std::shared_ptr<Hal::INfcClientCallback> callback{};
    Bytes nci{};
    std::uint64_t generation = 0;
};

class WsaNfc final : public Hal::BnNfc {
public:
    explicit WsaNfc(unique_fd wake)
        : m_wake(std::move(wake)), m_death(MakeDeathRecipient()),
          m_local([this](Bytes p) { LocalReply(std::move(p)); }),
          m_worker([this] { Run(); }) {}
    ~WsaNfc() override {
        m_stopping = true;
        Kick();
        m_worker.join();
    }

    ScopedAStatus open(const std::shared_ptr<Hal::INfcClientCallback>& callback) override {
        if (!callback) return Failure();
        return Queue({Op::Open, callback});
    }
    ScopedAStatus close(Hal::NfcCloseType) override { return Queue({Op::Close}); }
    ScopedAStatus coreInitialized() override { return Queue({Op::CoreInitialized}); }
    ScopedAStatus preDiscover() override { return Queue({Op::PreDiscover}); }
    ScopedAStatus powerCycle() override { return Queue({Op::PowerCycle}); }
    ScopedAStatus factoryReset() override { return ScopedAStatus::ok(); }  // no persistent controller state
    ScopedAStatus getConfig(Hal::NfcConfig* out) override {
        *out = {};
        out->maxIsoDepTransceiveLength = static_cast<std::int32_t>(kMaxApdu);
        out->presenceCheckAlgorithm = Hal::PresenceCheckAlgorithm::ISO_DEP_NAK;
        out->nfaProprietaryCfg = {-1, -1, -1, -1, -1, -1, -1, -1, -1, -1};
        return ScopedAStatus::ok();
    }
    ScopedAStatus write(const Bytes& nci, std::int32_t* written) override {
        *written = 0;
        if (nci.size() < kHeaderSize || nci.size() > kMaxPacket ||
            nci.size() != kHeaderSize + nci[2]) return Failure();
        auto result = Queue({Op::Write, {}, nci});
        if (result.isOk()) *written = static_cast<std::int32_t>(nci.size());
        return result;
    }
    ScopedAStatus setEnableVerboseLogging(bool enable) override {
        m_verbose = enable;
        return ScopedAStatus::ok();
    }
    ScopedAStatus isVerboseLoggingEnabled(bool* enabled) override {
        *enabled = m_verbose;
        return ScopedAStatus::ok();
    }
    ScopedAStatus controlGranted(Hal::NfcStatus* status) override {
        *status = Hal::NfcStatus::OK;  // no vendor operations need to take control
        return ScopedAStatus::ok();
    }

private:
    struct Client {
        std::weak_ptr<WsaNfc> service;
        std::uint64_t generation;
    };

    static AIBinder_DeathRecipient* MakeDeathRecipient() {
        auto* recipient = AIBinder_DeathRecipient_new([](void* cookie) {
            const auto& client = *static_cast<Client*>(cookie);
            if (const auto service = client.service.lock()) service->ClientDied(client.generation);
        });
        if (recipient) AIBinder_DeathRecipient_setOnUnlinked(recipient, [](void* cookie) {
            delete static_cast<Client*>(cookie);
        });
        return recipient;
    }

    static ScopedAStatus Failure() {
        return ScopedAStatus::fromServiceSpecificError(static_cast<int>(Hal::NfcStatus::FAILED));
    }

    void Kick() { (void)TEMP_FAILURE_RETRY(eventfd_write(m_wake.get(), 1)); }

    ScopedAStatus Queue(Request request) {
        {
            std::lock_guard lock(m_mutex);
            if (m_requests.size() >= kMaxQueue || m_stopping) return Failure();
            if (request.op != Op::Open && !m_open) return Failure();
            if (request.op == Op::Open) {
                m_open = true;
                ++m_generation;
            }
            if (request.op == Op::Close) m_open = false;
            request.generation = m_generation;
            m_requests.push_back(std::move(request));
        }
        Kick();
        return ScopedAStatus::ok();
    }

    void ClientDied(std::uint64_t generation) {
        {
            std::lock_guard lock(m_mutex);
            if (m_generation == generation) m_open = false;
            m_requests.push_back({Op::ClientDied, {}, {}, generation});
        }
        Kick();
    }

    void ForgetClient() {
        if (m_callback && m_cookie) {
            AIBinder_unlinkToDeath(m_callback->asBinder().get(), m_death.get(), m_cookie);
            m_cookie = nullptr;  // onUnlinked owns the cookie
        }
        m_callback.reset();
    }

    // The NFC stack's Binder callbacks are synchronous. Nothing holds m_mutex while calling one,
    // so even a reentrant write or close is queued rather than deadlocking the NFC stack.
    void Deliver(const Bytes& p) {
        if (m_callback && !m_callback->sendData(p).isOk()) ClientDied(m_activeGeneration);
    }
    void Event(Hal::NfcEvent event) {
        if (m_callback && !m_callback->sendEvent(event, Hal::NfcStatus::OK).isOk()) ClientDied(m_activeGeneration);
    }
    void LocalReply(Bytes p) {
        if (m_observeOnly) m_pending.push_back(std::move(p));
        else Deliver(p);
    }

    void DropPeer(bool finishPending) {
        m_peer.reset();
        m_replay.clear();
        m_input.clear();
        m_output.clear();
        m_sent = 0;
        auto pending = std::exchange(m_pending, {});
        if (!finishPending) return;
        for (const auto& reply : pending) Deliver(reply);
        m_local.Card(std::nullopt);  // reports RF link loss if Android had an active tag
    }

    void ResetLocal() {
        m_local = Controller([this](Bytes p) { LocalReply(std::move(p)); });
    }

    void Accept(int listener) {
        sockaddr_vm vm{};
        socklen_t len = sizeof(vm);
        unique_fd peer(accept4(listener, reinterpret_cast<sockaddr*>(&vm), &len, SOCK_CLOEXEC | SOCK_NONBLOCK));
        if (!peer.ok() || len < sizeof(vm) || vm.svm_family != AF_VSOCK || vm.svm_cid != VMADDR_CID_HOST ||
            m_peer.ok()) return;
        m_peer = std::move(peer);
        for (auto& command : m_local.SyncPackets()) {
            if (m_output.size() >= kMaxQueue) {
                DropPeer(true);
                return;
            }
            if ((command[0] & kPbf) == 0) {
                m_replay.push_back({static_cast<std::uint8_t>((command[0] & 0x0f) | kRsp), command[1]});
                if (command[0] == kCmd && command[1] == 0) m_replay.push_back({kNtf, 0});
            }
            m_output.push_back(std::move(command));
        }
    }

    void Process(Request request) {
        switch (request.op) {
        case Op::Open:
            // A port that could not be bound or that failed later is tried again whenever the
            // stack opens the HAL (turning NFC off and on), so it is not dead until a reboot.
            if (!m_listener.ok()) m_listener = Listen();
            if (m_callback) DropPeer(false);
            ForgetClient();
            ResetLocal();
            m_activeGeneration = request.generation;
            m_callback = std::move(request.callback);
            if (m_death.get() && AIBinder_isRemote(m_callback->asBinder().get())) {
                auto* cookie = new Client{ref<WsaNfc>(), m_activeGeneration};
                if (AIBinder_linkToDeath(m_callback->asBinder().get(), m_death.get(), cookie) == STATUS_OK) {
                    m_cookie = cookie;
                }
            }
            Event(Hal::NfcEvent::OPEN_CPLT);
            break;
        case Op::Close:
            DropPeer(false);
            ResetLocal();
            Event(Hal::NfcEvent::CLOSE_CPLT);
            ForgetClient();
            break;
        case Op::PowerCycle:
            DropPeer(false);
            ResetLocal();
            Event(Hal::NfcEvent::OPEN_CPLT);
            break;
        case Op::CoreInitialized: Event(Hal::NfcEvent::POST_INIT_CPLT); break;
        case Op::PreDiscover: Event(Hal::NfcEvent::PRE_DISCOVER_CPLT); break;
        case Op::ClientDied:
            if (m_callback && request.generation == m_activeGeneration) {
                DropPeer(false);
                ResetLocal();
                ForgetClient();
            }
            break;
        case Op::Write:
            if (!m_callback) break;
            if (m_output.size() >= kMaxQueue) DropPeer(true);
            if (!m_peer.ok()) {
                m_local.Packet(request.nci);
            } else {
                // NCI serializes control messages. Keep the shadow replies to its outstanding
                // command in case the socket breaks mid-command. APDUs are never replayed.
                if ((request.nci[0] & kTypeMask) == kCmd) {
                    if (m_pending.size() >= kMaxQueue) {
                        DropPeer(true);
                        m_local.Packet(request.nci);
                        break;
                    }
                    m_observeOnly = true;
                    m_local.Packet(request.nci);
                    m_observeOnly = false;
                }
                m_output.push_back(std::move(request.nci));
            }
            break;
        }
    }

    bool Receive() {
        std::array<std::uint8_t, kMaxPacket> buffer{};
        const auto n = TEMP_FAILURE_RETRY(recv(m_peer.get(), buffer.data(), buffer.size(), 0));
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) return true;
        if (n <= 0) return false;
        m_input.insert(m_input.end(), buffer.begin(), buffer.begin() + n);
        std::size_t used = 0;
        while (m_input.size() - used >= kHeaderSize) {
            const auto size = kHeaderSize + m_input[used + 2];
            if (m_input.size() - used < size) break;
            const auto p = std::span(m_input).subspan(used, size);
            Bytes frame(p.begin(), p.end());
            if (!m_replay.empty()) {
                const auto header = Of(frame);
                if (m_replay.front() != header || size < 4 ||
                    ((header.first & kTypeMask) == kRsp && frame[3] != 0)) return false;
                m_replay.pop_front();
            } else {
                if (!m_pending.empty() && Of(m_pending.front()) == Of(frame)) m_pending.pop_front();
                m_local.ObserveRf(frame);
                Deliver(frame);
            }
            used += size;
        }
        m_input.erase(m_input.begin(), m_input.begin() + static_cast<std::ptrdiff_t>(used));
        return true;
    }

    bool Flush() {
        while (!m_output.empty()) {
            const auto& p = m_output.front();
            const auto n = TEMP_FAILURE_RETRY(send(m_peer.get(), p.data() + m_sent, p.size() - m_sent, MSG_NOSIGNAL));
            if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) return true;
            if (n <= 0) return false;
            m_sent += static_cast<std::size_t>(n);
            if (m_sent == p.size()) {
                m_output.pop_front();
                m_sent = 0;
            }
        }
        return true;
    }

    void Run() {
        m_listener = Listen();
        while (!m_stopping) {
            pollfd fds[]{{m_wake.get(), POLLIN, 0}, {m_listener.get(), POLLIN, 0},
                         {m_peer.get(), static_cast<short>(POLLIN | (m_output.empty() ? 0 : POLLOUT)), 0}};
            if (TEMP_FAILURE_RETRY(poll(fds, 3, -1)) < 0 || m_stopping) break;
            // Read the socket before its HUP: Hyper-V can deliver a final response with the close.
            if (fds[2].revents & POLLIN) {
                if (!Receive()) DropPeer(true);
            } else if (fds[2].revents & (POLLERR | POLLHUP | POLLNVAL)) {
                DropPeer(true);
            }
            if ((fds[2].revents & POLLOUT) && m_peer.ok() && !Flush()) DropPeer(true);
            if (fds[1].revents & (POLLERR | POLLHUP | POLLNVAL)) m_listener.reset();
            if ((fds[1].revents & POLLIN) && m_listener.ok()) Accept(m_listener.get());
            if (fds[0].revents & POLLIN) {
                eventfd_t ticks = 0;
                (void)TEMP_FAILURE_RETRY(eventfd_read(m_wake.get(), &ticks));
                std::deque<Request> requests;
                {
                    std::lock_guard lock(m_mutex);
                    requests.swap(m_requests);
                }
                for (auto& request : requests) Process(std::move(request));
            }
            if (fds[0].revents & (POLLERR | POLLHUP | POLLNVAL)) break;
        }
        ForgetClient();
    }

    unique_fd m_wake;
    std::mutex m_mutex;  // only the Binder queue and logical open/close state
    std::deque<Request> m_requests;
    bool m_open = false;
    std::uint64_t m_generation = 0;
    std::atomic<bool> m_stopping{false}, m_verbose{false};
    ndk::ScopedAIBinder_DeathRecipient m_death;

    std::shared_ptr<Hal::INfcClientCallback> m_callback;  // worker thread owns everything below
    Client* m_cookie = nullptr;
    std::uint64_t m_activeGeneration = 0;
    bool m_observeOnly = false;
    Controller m_local;
    unique_fd m_listener, m_peer;
    Bytes m_input;
    std::deque<Bytes> m_output, m_pending;
    std::deque<Header> m_replay;
    std::size_t m_sent = 0;
    std::thread m_worker;
};

}  // namespace
}  // namespace WN::Nfc

int main() {
    android::base::unique_fd wake(eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK));
    if (!wake.ok()) return 1;
    ABinderProcess_setThreadPoolMaxThreadCount(0);
    auto hal = ndk::SharedRefBase::make<WN::Nfc::WsaNfc>(std::move(wake));
    const std::string name = std::string(hal->descriptor) + "/default";
    if (AServiceManager_addService(hal->asBinder().get(), name.c_str()) != STATUS_OK) {
        ALOGE("Could not register %s", name.c_str());
        return 1;
    }
    ABinderProcess_joinThreadPool();
    return 0;
}
