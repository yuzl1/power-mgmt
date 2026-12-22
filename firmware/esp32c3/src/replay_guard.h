#pragma once

#include <Arduino.h>

#include <cstdint>

namespace powernode {

enum class RequestLookupResult {
  kMiss,
  kMatch,
  kConflict,
};

enum class NonceResult {
  kAccepted,
  kReplay,
  kCacheFull,
};

class ReplayGuard {
 public:
  NonceResult acceptNonce(const String& nonce, uint64_t nowUptimeMs);
  RequestLookupResult lookupRequest(const String& requestId,
                                    const String& fingerprint,
                                    uint64_t nowUptimeMs,
                                    String& cachedReply);
  bool hasRequestCapacity(uint64_t nowUptimeMs);
  bool storeRequest(const String& requestId,
                    const String& fingerprint,
                    const String& reply,
                    uint64_t nowUptimeMs);

 private:
  static constexpr size_t kNonceCapacity = 256;
  static constexpr size_t kRequestCapacity = 256;

  struct NonceEntry {
    bool used = false;
    String value;
    uint64_t seenAtMs = 0;
  };

  struct RequestEntry {
    bool used = false;
    String requestId;
    String fingerprint;
    String reply;
    uint64_t seenAtMs = 0;
  };

  void prune(uint64_t nowUptimeMs);

  NonceEntry nonces_[kNonceCapacity];
  RequestEntry requests_[kRequestCapacity];
};

}  // namespace powernode
