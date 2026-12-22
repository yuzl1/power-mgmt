#include "replay_guard.h"

#include "node_config.h"

namespace powernode {

void ReplayGuard::prune(uint64_t nowUptimeMs) {
  for (NonceEntry& entry : nonces_) {
    if (entry.used && nowUptimeMs >= entry.seenAtMs + kReplayWindowMs) {
      entry.used = false;
      entry.value = String();
      entry.seenAtMs = 0;
    }
  }
  for (RequestEntry& entry : requests_) {
    if (entry.used && nowUptimeMs >= entry.seenAtMs + kReplayWindowMs) {
      entry.used = false;
      entry.requestId = String();
      entry.fingerprint = String();
      entry.reply = String();
      entry.seenAtMs = 0;
    }
  }
}

NonceResult ReplayGuard::acceptNonce(const String& nonce, uint64_t nowUptimeMs) {
  prune(nowUptimeMs);
  NonceEntry* freeEntry = nullptr;
  for (NonceEntry& entry : nonces_) {
    if (entry.used) {
      if (entry.value == nonce) {
        return NonceResult::kReplay;
      }
    } else if (freeEntry == nullptr) {
      freeEntry = &entry;
    }
  }
  if (freeEntry == nullptr) {
    return NonceResult::kCacheFull;
  }
  freeEntry->used = true;
  freeEntry->value = nonce;
  freeEntry->seenAtMs = nowUptimeMs;
  return NonceResult::kAccepted;
}

RequestLookupResult ReplayGuard::lookupRequest(const String& requestId,
                                               const String& fingerprint,
                                               uint64_t nowUptimeMs,
                                               String& cachedReply) {
  prune(nowUptimeMs);
  cachedReply = String();
  for (const RequestEntry& entry : requests_) {
    if (entry.used && entry.requestId == requestId) {
      if (entry.fingerprint == fingerprint) {
        cachedReply = entry.reply;
        return RequestLookupResult::kMatch;
      }
      return RequestLookupResult::kConflict;
    }
  }
  return RequestLookupResult::kMiss;
}

bool ReplayGuard::hasRequestCapacity(uint64_t nowUptimeMs) {
  prune(nowUptimeMs);
  for (const RequestEntry& entry : requests_) {
    if (!entry.used) {
      return true;
    }
  }
  return false;
}

bool ReplayGuard::storeRequest(const String& requestId,
                               const String& fingerprint,
                               const String& reply,
                               uint64_t nowUptimeMs) {
  prune(nowUptimeMs);
  for (RequestEntry& entry : requests_) {
    if (!entry.used) {
      entry.used = true;
      entry.requestId = requestId;
      entry.fingerprint = fingerprint;
      entry.reply = reply;
      entry.seenAtMs = nowUptimeMs;
      return true;
    }
  }
  return false;
}

}  // namespace powernode
