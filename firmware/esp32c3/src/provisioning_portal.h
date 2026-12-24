#pragma once

#include "node_config.h"
#include "relay_manager.h"

#include <Arduino.h>
#include <DNSServer.h>
#include <WebServer.h>

namespace powernode {

class ProvisioningPortal {
 public:
  bool attach(WebServer& server,
              NodeConfig& config,
              RelayManager& relays,
              String& error);
  bool startAccessPoint(String& error);
  void stopAccessPoint();
  void loop();

  bool active() const { return portalActive_; }
  bool restartScheduled() const { return restartScheduled_; }
  bool restartDue(uint32_t nowMs) const;
  bool takeExitPortalRequest();
  String accessPointName() const { return apSsid_; }
  String mdnsHostname() const { return mdnsHostname_; }

 private:
  void handleRoot();
  void handleManage();
  void handleLogin();
  void handleLogout();
  void handleManageStatus();
  void handleWifiScan();
  void handleManageConfig();
  void handleManageServer();
  void handleWifiReset();
  void handleExitPortal();
  void handleNotFound();

  bool authorized();
  void refreshSession();
  void setSessionCookie(const String& token, uint32_t maxAgeSeconds);
  void clearSessionCookie();
  void scheduleRestart(uint32_t delayMs);
  String renderLogin(const String& error, int status);
  String renderManage(const String& error, int status);
  String renderResult(const String& title, const String& message);
  bool parseCidrs(const String& input,
                  std::vector<String>& cidrs,
                  String& error) const;
  void sendHtml(int status, const String& page);
  void sendRedirect(const String& location);

  WebServer* server_ = nullptr;
  NodeConfig* existing_ = nullptr;
  RelayManager* relays_ = nullptr;
  DNSServer dns_;
  bool active_ = false;
  bool portalActive_ = false;
  bool restartScheduled_ = false;
  bool exitPortalRequested_ = false;
  uint32_t restartAtMs_ = 0;
  uint32_t sessionExpiresAtMs_ = 0;
  uint32_t lockedUntilMs_ = 0;
  uint8_t failedLogins_ = 0;
  String adminSession_;
  String apSsid_;
  String mdnsHostname_;
  String lastSsid_;
  String lastName_;
  String lastServerUrl_;
  String lastEnrollmentTokenId_;
  String lastCidrs_;
  String lastChannels_;
};

}  // namespace powernode
