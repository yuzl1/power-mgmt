#pragma once

#include "node_config.h"
#include "replay_guard.h"

#include <Arduino.h>
#include <WebServer.h>

namespace powernode {

struct AuthResult {
  bool ok = false;
  int status = 500;
  const char* code = "AUTH_ERROR";
  const char* message = "authentication failed";
};

String sha256Hex(const String& data);
String signNodeRequest(const String& token,
                       const String& method,
                       const String& path,
                       int64_t timestampMs,
                       const String& nonce,
                       const String& body);
String randomNonceHex();
AuthResult authenticateSignedRequest(WebServer& server,
                                     const NodeConfig& config,
                                     ReplayGuard& replayGuard,
                                     const String& method,
                                     const String& path,
                                     const String& body,
                                     bool forceToken);

}  // namespace powernode
