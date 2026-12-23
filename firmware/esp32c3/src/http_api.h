#pragma once

#include "auth_guard.h"
#include "node_config.h"
#include "ota_manager.h"
#include "relay_manager.h"
#include "replay_guard.h"

#include <Arduino.h>
#include <WebServer.h>

namespace powernode {

class NodeHttpApi {
 public:
  bool begin(WebServer& server,
             NodeConfig& config,
             RelayManager& relays,
             ReplayGuard& replayGuard,
             OtaManager& ota,
             String& error);
  void loop();
  void setPortalActive(bool active) { portalActive_ = active; }
  bool restartDue(uint32_t nowMs) const;

 private:
  void handleHealth();
  void handleStatus();
  void handlePowerPulse();
  void handleResetPulse();
  void handleForceOff();
  void handleRelease();
  void handleRelayConfig();
  void handleWifiUpdate();
  void handleOtaStart();
  void handleOtaStatus();

  bool readRequestBody(String& body, bool& tooLarge);
  bool authenticate(const String& method,
                    const String& path,
                    const String& body,
                    bool forceToken);
  void handleShortPulse(const String& path, bool resetOnly);
  uint16_t responseStatusFor(StartStatus status) const;

  void sendJson(int status, const String& payload);
  void sendError(int status,
                 const char* code,
                 const char* message,
                 const String& requestId = String(),
                 int channel = -1,
                 uint64_t busyUntilReportMs = 0);
  void sendAuthError(const AuthResult& auth);
  String failurePayload(const char* code,
                        const char* message,
                        const String& requestId = String(),
                        int channel = -1,
                        uint64_t busyUntilReportMs = 0) const;

  WebServer* server_ = nullptr;
  NodeConfig* config_ = nullptr;
  RelayManager* relays_ = nullptr;
  ReplayGuard* replayGuard_ = nullptr;
  OtaManager* ota_ = nullptr;
  bool active_ = false;
  bool portalActive_ = false;
  bool restartScheduled_ = false;
  uint32_t restartAtMs_ = 0;
};

}  // namespace powernode
