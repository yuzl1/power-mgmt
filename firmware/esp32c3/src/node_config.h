#pragma once

#include <Arduino.h>

#include <cstdint>
#include <vector>

namespace powernode {

constexpr const char* kFirmwareVersion = "2.1.1";
constexpr uint32_t kMinPulseMs = 10;
constexpr uint32_t kMaxShortPulseMs = 1000;
constexpr uint32_t kMinForceOffMs = 4000;
constexpr uint32_t kMaxForceOffMs = 6000;
constexpr size_t kMaxBodyBytes = 4096;
constexpr size_t kMaxChannels = 16;
constexpr uint32_t kMaxClockSkewMs = 300000;
constexpr uint32_t kReplayWindowMs = 600000;
constexpr uint32_t kWatchdogTimeoutMs = 8000;
constexpr int kBootButtonGpio = 9;
constexpr int kStatusLedGpio = 8;
constexpr int kMaxChannelsPerGpioCount = 14;
constexpr uint32_t kBootButtonShortMinMs = 50;
constexpr uint32_t kBootButtonShortMaxMs = 2000;
constexpr uint32_t kBootResetHoldMs = 5000;
constexpr uint32_t kWifiAttemptTimeoutMs = 25000;
constexpr uint32_t kPortalFallbackAfterMs = 60000;
constexpr uint32_t kPortalTemporaryDurationMs = 300000;
constexpr uint32_t kPortalSessionTimeoutMs = 600000;
constexpr uint32_t kAdminSessionTimeoutMs = 1800000;
constexpr uint32_t kEnrollRetryIntervalMs = 15000;
constexpr uint32_t kClockRetryIntervalMs = 10000;
constexpr uint32_t kAnnounceDefaultIntervalMs = 5000;
constexpr uint32_t kOtaMinImageBytes = 1024;
constexpr uint32_t kOtaMaxImageBytes = 1310720;
// Intentionally empty: a management server is addressed by an explicit origin
// (usually an IPv4 literal). Defaulting to an mDNS name such as
// "http://powerd.local" only works on networks whose DNS/mDNS path resolves
// .local names from the ESP32-C3, and silently breaks heartbeats when it does
// not.
constexpr const char* kDefaultServerUrl = "";

// Local management credentials, configurable at compile time via build_flags:
//   -DPOWER_NODE_ADMIN_PASSWORD='"..."'
// The provisioning AP is open by design; change the default admin password
// before building production firmware.
#ifndef POWER_NODE_ADMIN_PASSWORD
#define POWER_NODE_ADMIN_PASSWORD "admin"
#endif

struct ChannelConfig {
  uint16_t channel = 0;
  int gpio = -1;
  String name;
  uint8_t idleLevel = 1;
  uint8_t activeLevel = 0;
  uint32_t pulseMs = 150;
  uint32_t maxPulseMs = kMaxShortPulseMs;
  bool trigger3v3Supported = true;
  bool externalDriver = false;
};

struct GpioCapability {
  int gpio = -1;
  bool usable = false;
  bool reserved = false;
  String note;
};

struct CandidateWifi {
  bool present = false;
  String ssid;
  String password;
};

struct NodeConfig {
  bool provisioned = false;
  String wifiSsid;
  String wifiPassword;
  String serverUrl;
  String enrollmentTokenId;
  String enrollmentToken;
  String nodeId;
  String nodeName;
  String token;
  String forceToken;
  std::vector<String> allowCidrs;
  std::vector<ChannelConfig> channels;

  bool isEnrolled() const {
    return !nodeId.isEmpty() && !token.isEmpty() && !forceToken.isEmpty();
  }
  bool hasWifi() const {
    return !wifiSsid.isEmpty();
  }
  bool hasBootstrap() const {
    return !serverUrl.isEmpty() && !enrollmentTokenId.isEmpty() &&
           !enrollmentToken.isEmpty();
  }
};

std::vector<ChannelConfig> defaultChannels();
std::vector<GpioCapability> gpioCapabilities();
bool isValidAccessibleGpio(int gpio);
bool validateChannelList(const std::vector<ChannelConfig>& channels, String& error);
bool validateNodeConfig(const NodeConfig& config, String& error);
bool validateBootstrapConfig(const NodeConfig& config, String& error);
bool validateServerUrl(const String& url, String& error);
String normalizeServerUrl(const String& url);
bool parseChannelsJson(const String& input,
                       std::vector<ChannelConfig>& channels,
                       String& error,
                       bool allowEmpty = false);
String channelsToJson(const std::vector<ChannelConfig>& channels, bool pretty = false);
String configToJson(const NodeConfig& config);
bool configFromJson(const String& input, NodeConfig& config, String& error);
String htmlEscape(const String& value);
String maskToken(const String& value);

}  // namespace powernode
