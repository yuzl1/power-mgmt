#include "auth_guard.h"
#include "clock_util.h"
#include "config_store.h"
#include "http_api.h"
#include "node_config.h"
#include "ota_manager.h"
#include "provisioning_portal.h"
#include "relay_manager.h"

#include <Arduino.h>
#include <ArduinoJson.h>
#include <ESPmDNS.h>
#include <HTTPClient.h>
#include <WebServer.h>
#include <WiFi.h>
#include <WiFiClient.h>
#include <esp_ota_ops.h>
#include <esp_task_wdt.h>
#include <sys/time.h>

namespace {

using namespace powernode;

constexpr uint32_t kWifiRetryIntervalMs = 10000;
constexpr uint8_t kLedOffLevel = HIGH;
constexpr uint8_t kLedOnLevel = LOW;

enum class RunMode {
  kStation,
  kAccessPoint,
};

WebServer g_server(80);
NodeConfig g_config;
NodeConfig g_activeFallback;
RelayManager g_relays;
ReplayGuard g_replayGuard;
OtaManager g_ota;
ProvisioningPortal g_portal;
NodeHttpApi g_api;

RunMode g_mode = RunMode::kStation;
bool g_trialCandidate = false;
bool g_temporaryPortal = false;
bool g_wifiWasConnected = false;
bool g_wifiEverConnected = false;
bool g_mdnsStarted = false;
bool g_statusLedAvailable = false;
bool g_statusLedOn = false;
bool g_restartScheduled = false;
bool g_otaRestartScheduled = false;
bool g_bootButtonWasDown = false;
bool g_bootResetTriggered = false;
uint32_t g_bootButtonDownAtMs = 0;
uint32_t g_portalDeadlineMs = 0;
uint32_t g_wifiCycleStartedMs = 0;
uint32_t g_lastWifiAttemptMs = 0;
uint32_t g_lastLedChangeMs = 0;
uint32_t g_restartAtMs = 0;
uint32_t g_nextClockSyncMs = 0;
uint32_t g_nextEnrollMs = 0;
uint32_t g_nextAnnounceMs = 0;
uint32_t g_lastAnnounceErrorLogMs = 0;
uint32_t g_heartbeatIntervalMs = kAnnounceDefaultIntervalMs;
String g_restartReason;
String g_cliLine;
bool g_cliOverflow = false;
String g_serverResolvedHost;
IPAddress g_serverResolvedIp;
String g_serverPersistedHost;
String g_serverPersistedIp;

void feedWatchdog() {
  esp_task_wdt_reset();
}

void logLine(const String& message) {
  Serial.println(message);
}

void logLine(const char* message) {
  Serial.println(message);
}

String int64Text(int64_t value) {
  char buffer[24];
  snprintf(buffer, sizeof(buffer), "%lld", static_cast<long long>(value));
  return String(buffer);
}

void setStatusLed(bool on) {
  if (!g_statusLedAvailable || g_statusLedOn == on) {
    return;
  }
  g_statusLedOn = on;
  digitalWrite(kStatusLedGpio, on ? kLedOnLevel : kLedOffLevel);
}

void updateStatusLed(uint32_t nowMs, uint32_t blinkIntervalMs, bool steadyOn) {
  if (!g_statusLedAvailable) {
    return;
  }
  if (steadyOn) {
    g_lastLedChangeMs = nowMs;
    setStatusLed(true);
    return;
  }
  if (nowMs - g_lastLedChangeMs >= blinkIntervalMs) {
    g_lastLedChangeMs = nowMs;
    setStatusLed(!g_statusLedOn);
  }
}

void initStatusLed() {
  if (g_relays.usesGpio(kStatusLedGpio)) {
    g_statusLedAvailable = false;
    logLine("[led] GPIO8 is assigned to a relay; status LED disabled");
    return;
  }
  pinMode(kStatusLedGpio, OUTPUT);
  digitalWrite(kStatusLedGpio, kLedOffLevel);
  g_statusLedAvailable = true;
  g_statusLedOn = false;
}

void confirmRunningOtaImage() {
  const esp_partition_t* running = esp_ota_get_running_partition();
  if (running == nullptr) {
    return;
  }
  esp_ota_img_states_t state = ESP_OTA_IMG_UNDEFINED;
  if (esp_ota_get_state_partition(running, &state) != ESP_OK ||
      state != ESP_OTA_IMG_PENDING_VERIFY) {
    return;
  }
  const esp_err_t result = esp_ota_mark_app_valid_cancel_rollback();
  if (result == ESP_OK) {
    logLine("[ota] pending firmware image confirmed");
  } else {
    logLine(String("[ota] unable to confirm pending image: ") +
            esp_err_to_name(result));
  }
}

void stopMdns() {
  if (g_mdnsStarted) {
    MDNS.end();
    g_mdnsStarted = false;
  }
}

void startMdns() {
  stopMdns();
  if (!MDNS.begin(g_portal.mdnsHostname().c_str())) {
    logLine("[mdns] failed to start responder");
    return;
  }
  MDNS.addService("http", "tcp", 80);
  g_mdnsStarted = true;
  logLine(String("[mdns] http://") + g_portal.mdnsHostname() + ".local/manage");
}

void requestRestart(uint32_t delayMs, const String& reason) {
  if (g_restartScheduled) {
    return;
  }
  g_restartScheduled = true;
  g_restartAtMs = millis() + delayMs;
  g_restartReason = reason;
  logLine(String("[system] restart scheduled: ") + reason);
}

void performScheduledRestart(uint32_t nowMs) {
  if (g_portal.restartScheduled() && g_portal.restartDue(nowMs)) {
    requestRestart(1, "local configuration changed");
  }
  if (g_api.restartDue(nowMs)) {
    requestRestart(1, "remote Wi-Fi trial requested");
  }
  if (g_ota.restartPending() && !g_otaRestartScheduled) {
    g_otaRestartScheduled = true;
    requestRestart(1500, "OTA image verified");
  }
  if (!g_restartScheduled ||
      static_cast<int32_t>(nowMs - g_restartAtMs) < 0) {
    return;
  }
  g_relays.releaseAll();
  logLine(String("[system] restarting: ") + g_restartReason);
  delay(120);
  ESP.restart();
}

bool setWallClockMs(int64_t timestampMs) {
  if (timestampMs < 1700000000000LL ||
      timestampMs > 4102444800000LL) {
    return false;
  }
  struct timeval tv;
  tv.tv_sec = static_cast<time_t>(timestampMs / 1000LL);
  tv.tv_usec =
      static_cast<suseconds_t>((timestampMs % 1000LL) * 1000LL);
  return settimeofday(&tv, nullptr) == 0;
}

bool parseServerOrigin(const String& url,
                       String& scheme,
                       String& host,
                       String& suffix) {
  const int schemeEnd = url.indexOf("://");
  if (schemeEnd <= 0) {
    return false;
  }
  scheme = url.substring(0, schemeEnd);
  const int hostStart = schemeEnd + 3;
  int hostEnd = url.indexOf('/', hostStart);
  if (hostEnd < 0) {
    hostEnd = url.length();
  }
  const String authority = url.substring(hostStart, hostEnd);
  const int portStart = authority.indexOf(':');
  host = portStart < 0 ? authority : authority.substring(0, portStart);
  suffix = portStart < 0 ? String() : authority.substring(portStart);
  return !host.isEmpty();
}

// Resolves a ".local" server name through the mDNS component instead of the
// lwIP DNS client. Some networks never hand .local queries to multicast DNS,
// which leaves lwIP waiting until it fails; a direct mDNS query also works when
// the router's unicast DNS answers NXDOMAIN for the name.
IPAddress resolveLocalServerHost(const String& host) {
  if (!g_mdnsStarted || !host.endsWith(".local")) {
    return IPAddress();
  }
  const String label = host.substring(0, host.length() - 6);
  if (label.isEmpty()) {
    return IPAddress();
  }
  return MDNS.queryHost(label, 2000);
}

void forgetResolvedServerAddress() {
  g_serverResolvedHost = "";
  g_serverResolvedIp = IPAddress();
}

// Builds the request URL for a management-server path. IPv4 literals are used
// as-is; a host name is resolved through mDNS, then through the address the
// server last used successfully (survives reboots), and only then left to the
// platform DNS client.
String serverRequestUrl(const String& path) {
  String scheme;
  String host;
  String suffix;
  if (!parseServerOrigin(g_config.serverUrl, scheme, host, suffix)) {
    return g_config.serverUrl + path;
  }
  IPAddress address;
  if (address.fromString(host)) {
    return scheme + "://" + address.toString() + suffix + path;
  }
  if (host != g_serverResolvedHost ||
      static_cast<uint32_t>(g_serverResolvedIp) == 0) {
    IPAddress resolved = resolveLocalServerHost(host);
    if (static_cast<uint32_t>(resolved) == 0) {
      String storedHost;
      String storedAddress;
      if (loadLastServerAddress(storedHost, storedAddress) &&
          storedHost == host) {
        resolved.fromString(storedAddress);
      }
    }
    if (static_cast<uint32_t>(resolved) != 0) {
      g_serverResolvedHost = host;
      g_serverResolvedIp = resolved;
    } else {
      forgetResolvedServerAddress();
    }
  }
  if (static_cast<uint32_t>(g_serverResolvedIp) != 0) {
    return scheme + "://" + g_serverResolvedIp.toString() + suffix + path;
  }
  return g_config.serverUrl + path;
}

// Persists the address only after the server has actually answered, so a stale
// name mapping is never remembered.
void rememberServerAddress() {
  if (g_serverResolvedHost.isEmpty() ||
      static_cast<uint32_t>(g_serverResolvedIp) == 0) {
    return;
  }
  if (g_serverResolvedHost == g_serverPersistedHost &&
      g_serverResolvedIp.toString() == g_serverPersistedIp) {
    return;
  }
  if (saveLastServerAddress(g_serverResolvedHost,
                            g_serverResolvedIp.toString())) {
    g_serverPersistedHost = g_serverResolvedHost;
    g_serverPersistedIp = g_serverResolvedIp.toString();
    logLine(String("[net] server ") + g_serverPersistedHost + " -> " +
            g_serverPersistedIp);
  }
}

bool fetchServerTime(int64_t& timestampMs) {
  if (g_config.serverUrl.isEmpty() ||
      WiFi.status() != WL_CONNECTED) {
    return false;
  }
  WiFiClient client;
  HTTPClient http;
  http.setConnectTimeout(3000);
  http.setTimeout(5000);
  const String url = serverRequestUrl("/api/v1/time");
  if (!http.begin(client, url)) {
    return false;
  }
  const int status = http.GET();
  String body;
  if (status == HTTP_CODE_OK) {
    body = http.getString();
  }
  http.end();
  if (status > 0) {
    rememberServerAddress();
  }
  if (status != HTTP_CODE_OK || body.length() > 1024) {
    return false;
  }
  JsonDocument document;
  if (deserializeJson(document, body) || !document.is<JsonObject>()) {
    return false;
  }
  JsonVariantConst value = document["server_time_ms"];
  if (!value.is<int64_t>()) {
    return false;
  }
  timestampMs = value.as<int64_t>();
  return timestampMs >= 1700000000000LL;
}

void serviceClockSync(uint32_t nowMs) {
  int64_t wallNow = 0;
  if (wallClockMs(wallNow) && g_nextClockSyncMs != 0 &&
      static_cast<int32_t>(nowMs - g_nextClockSyncMs) < 0) {
    return;
  }
  if (static_cast<int32_t>(nowMs - g_nextClockSyncMs) < 0 &&
      g_nextClockSyncMs != 0) {
    return;
  }
  int64_t serverMs = 0;
  if (fetchServerTime(serverMs) && setWallClockMs(serverMs)) {
    g_nextClockSyncMs = nowMs + 6UL * 60UL * 60UL * 1000UL;
    logLine("[time] synchronized from powerd /api/v1/time");
    return;
  }
  g_nextClockSyncMs = nowMs + kClockRetryIntervalMs;
  if (!wallClockMs(wallNow)) {
    logLine("[time] waiting for SNTP or server time");
  }
}

void rollbackCandidateIfNeeded() {
  if (!g_trialCandidate) {
    return;
  }
  clearCandidateWifi();
  g_config = g_activeFallback;
  g_activeFallback = NodeConfig();
  g_trialCandidate = false;
  logLine("[wifi] candidate rejected; restored previous active Wi-Fi");
}

void startStationConnection(uint32_t nowMs) {
  g_mode = RunMode::kStation;
  g_wifiWasConnected = false;
  g_wifiEverConnected = false;
  g_wifiCycleStartedMs = nowMs;
  g_lastWifiAttemptMs = nowMs;
  WiFi.persistent(false);
  WiFi.mode(WIFI_STA);
  WiFi.setAutoReconnect(false);
  WiFi.setSleep(false);
  WiFi.disconnect(false, false);
  WiFi.begin(g_config.wifiSsid.c_str(), g_config.wifiPassword.c_str());
  configTime(0, 0, "pool.ntp.org", "time.cloudflare.com", "ntp.aliyun.com");
  logLine("[wifi] connecting to configured access point");
}

void enterPortalMode(bool temporary, const String& reason) {
  if (temporary) {
    rollbackCandidateIfNeeded();
  }
  if (reason.length() > 0) {
    logLine(String("[config] ") + reason);
  }
  if (g_portal.active()) {
    g_temporaryPortal = temporary;
    g_portalDeadlineMs =
        temporary ? millis() + kPortalTemporaryDurationMs : 0;
    return;
  }
  stopMdns();
  String error;
  if (!g_portal.startAccessPoint(error)) {
    logLine(String("[provisioning] failed to start AP: ") + error);
    g_mode = RunMode::kAccessPoint;
    g_temporaryPortal = temporary;
    g_portalDeadlineMs =
        temporary ? millis() + kPortalTemporaryDurationMs : 0;
    return;
  }
  g_mode = RunMode::kAccessPoint;
  g_temporaryPortal = temporary;
  g_portalDeadlineMs =
      temporary ? millis() + kPortalTemporaryDurationMs : 0;
  g_api.setPortalActive(true);
  startMdns();
  logLine(String("[provisioning] AP started: ") + g_portal.accessPointName());
  logLine("[provisioning] open http://192.168.4.1/manage after joining AP");
  if (temporary) {
    logLine("[provisioning] temporary portal preserves the existing configuration");
  }
}

bool leavePortalMode(uint32_t nowMs, bool userRequested) {
  if (!g_config.hasWifi()) {
    if (userRequested) {
      logLine("[config] no saved Wi-Fi to restore");
    }
    g_temporaryPortal = false;
    g_portalDeadlineMs = 0;
    return false;
  }
  g_portal.stopAccessPoint();
  g_api.setPortalActive(false);
  g_temporaryPortal = false;
  g_portalDeadlineMs = 0;
  stopMdns();
  startStationConnection(nowMs);
  logLine("[wifi] leaving provisioning AP and restoring station connection");
  return true;
}

void appendChannelStatus(JsonArray channels) {
  for (const ChannelSnapshot& channel : g_relays.snapshot()) {
    JsonObject item = channels.add<JsonObject>();
    item["channel"] = channel.channel;
    item["gpio"] = channel.gpio;
    item["name"] = channel.name;
    item["idle_level"] = channel.idleLevel;
    item["active_level"] = channel.activeLevel;
    item["level"] = channel.level;
    item["busy"] = channel.busy;
    if (channel.busy) {
      item["busy_until_ms"] = channel.busyUntilReportMs;
    } else {
      item["busy_until_ms"] = nullptr;
    }
    item["pulses"] = channel.pulses;
    item["last_pulse_ms"] = channel.lastPulseMs;
    item["fault"] = channel.fault;
  }
}

void appendGpioCapabilities(JsonArray gpios) {
  const std::vector<ChannelSnapshot> channelSnapshots = g_relays.snapshot();
  for (const GpioCapability& capability : gpioCapabilities()) {
    JsonObject item = gpios.add<JsonObject>();
    item["gpio"] = capability.gpio;
    item["usable"] = capability.usable;
    item["reserved"] = capability.reserved;
    item["note"] = capability.note;
    int channelIndex = -1;
    for (const ChannelSnapshot& channel : channelSnapshots) {
      if (channel.gpio == capability.gpio) {
        channelIndex = static_cast<int>(channel.channel);
        break;
      }
    }
    if (channelIndex >= 0) {
      item["channel"] = channelIndex;
    } else {
      item["channel"] = nullptr;
    }
  }
}

bool signedNodeHttpRequest(const String& method,
                           const String& path,
                           const String& token,
                           const String& enrollmentTokenId,
                           const String& nodeIdHeader,
                           const String& body,
                           int& responseCode,
                           String& responseBody) {
  responseCode = 0;
  responseBody = "";
  int64_t timestampMs = 0;
  if (!wallClockMs(timestampMs)) {
    return false;
  }
  const String nonce = randomNonceHex();
  const String signature =
      signNodeRequest(token, method, path, timestampMs, nonce, body);
  if (nonce.isEmpty() || signature.isEmpty()) {
    return false;
  }
  WiFiClient client;
  HTTPClient http;
  http.setConnectTimeout(4000);
  http.setTimeout(7000);
  const String url = serverRequestUrl(path);
  if (!http.begin(client, url)) {
    return false;
  }
  http.addHeader("Content-Type", "application/json");
  if (!enrollmentTokenId.isEmpty()) {
    http.addHeader("X-Enrollment-Token-Id", enrollmentTokenId);
  }
  if (!nodeIdHeader.isEmpty()) {
    http.addHeader("X-Node-Id", nodeIdHeader);
  }
  http.addHeader("X-Timestamp", int64Text(timestampMs));
  http.addHeader("X-Nonce", nonce);
  http.addHeader("X-Signature", signature);
  if (method == "GET") {
    responseCode = http.GET();
  } else {
    responseCode =
        http.POST(reinterpret_cast<uint8_t*>(const_cast<char*>(body.c_str())),
                  body.length());
  }
  if (responseCode > 0) {
    responseBody = http.getString();
    if (responseBody.length() > 16384) {
      responseBody = "";
      responseCode = 502;
    }
  }
  http.end();
  if (responseCode > 0) {
    rememberServerAddress();
  }
  return responseCode > 0;
}

String nodeEnrollBody() {
  JsonDocument document;
  document["mac"] = WiFi.macAddress();
  document["name"] = g_config.nodeName;
  document["ip"] = WiFi.localIP().toString();
  document["firmware"] = kFirmwareVersion;
  document["rssi"] = WiFi.RSSI();
  document["base_url"] = String("http://") + WiFi.localIP().toString();
  appendChannelStatus(document["channels"].to<JsonArray>());
  String body;
  serializeJson(document, body);
  return body;
}

void serviceEnrollment(uint32_t nowMs) {
  if (g_config.isEnrolled() || !g_config.hasBootstrap()) {
    return;
  }
  if (g_nextEnrollMs != 0 &&
      static_cast<int32_t>(nowMs - g_nextEnrollMs) < 0) {
    return;
  }
  int64_t wallNow = 0;
  if (!wallClockMs(wallNow)) {
    g_nextEnrollMs = nowMs + 1000;
    return;
  }
  feedWatchdog();
  const String body = nodeEnrollBody();
  int responseCode = 0;
  String responseBody;
  const bool transportOk = signedNodeHttpRequest(
      "POST",
      "/api/v1/nodes/enroll",
      g_config.enrollmentToken,
      g_config.enrollmentTokenId,
      String(),
      body,
      responseCode,
      responseBody);
  feedWatchdog();
  g_nextEnrollMs = nowMs + kEnrollRetryIntervalMs;
  if (!transportOk) {
    logLine("[enroll] server unreachable; retry scheduled");
    return;
  }
  JsonDocument reply;
  const DeserializationError parseError =
      deserializeJson(reply, responseBody);
  if (responseCode != 200 || parseError || !reply.is<JsonObject>() ||
      !reply["ok"].is<bool>() || !reply["ok"].as<bool>()) {
    const char* error = reply["error"].is<const char*>()
                            ? reply["error"].as<const char*>()
                            : "enrollment rejected";
    logLine(String("[enroll] HTTP ") + responseCode + ": " + error);
    return;
  }
  const char* nodeId = reply["node_id"];
  const char* name = reply["name"];
  const char* token = reply["token"];
  const char* forceToken = reply["force_token"];
  if (nodeId == nullptr || token == nullptr || forceToken == nullptr) {
    logLine("[enroll] response is missing node credentials");
    return;
  }
  g_config.nodeId = String(nodeId);
  if (name != nullptr && String(name).length() > 0) {
    g_config.nodeName = String(name);
  }
  g_config.token = String(token);
  g_config.forceToken = String(forceToken);
  g_config.enrollmentToken = "";
  g_config.enrollmentTokenId = "";
  String error;
  if (!validateNodeConfig(g_config, error) ||
      !saveNodeConfig(g_config, error)) {
    logLine(String("[enroll] unable to save node identity: ") + error);
    return;
  }
  if (reply["heartbeat_interval_ms"].is<long>()) {
    const long interval = reply["heartbeat_interval_ms"].as<long>();
    if (interval >= 2000 && interval <= 60000) {
      g_heartbeatIntervalMs = static_cast<uint32_t>(interval);
    }
  }
  g_nextEnrollMs = 0;
  g_nextAnnounceMs = nowMs;
  g_nextClockSyncMs = nowMs + 6UL * 60UL * 60UL * 1000UL;
  logLine("[enroll] node registered; independent tokens saved in NVS");
}

String nodeAnnounceBody() {
  JsonDocument document;
  document["mac"] = WiFi.macAddress();
  document["ip"] = WiFi.localIP().toString();
  document["firmware"] = kFirmwareVersion;
  document["rssi"] = WiFi.RSSI();
  document["uptime_ms"] = uptimeMs();
  appendChannelStatus(document["channels"].to<JsonArray>());
  appendGpioCapabilities(document["gpios"].to<JsonArray>());
  JsonArray ports = document["ports"].to<JsonArray>();
  JsonObject httpPort = ports.add<JsonObject>();
  httpPort["port"] = 80;
  httpPort["transport"] = "tcp";
  httpPort["service"] = "http";
  httpPort["state"] = "listening";
  String body;
  serializeJson(document, body);
  return body;
}

void serviceAnnounce(uint32_t nowMs) {
  if (!g_config.isEnrolled()) {
    return;
  }
  if (g_nextAnnounceMs != 0 &&
      static_cast<int32_t>(nowMs - g_nextAnnounceMs) < 0) {
    return;
  }
  int64_t wallNow = 0;
  if (!wallClockMs(wallNow)) {
    g_nextAnnounceMs = nowMs + 1000;
    return;
  }
  feedWatchdog();
  const String body = nodeAnnounceBody();
  int responseCode = 0;
  String responseBody;
  const bool transportOk = signedNodeHttpRequest(
      "POST",
      "/api/v1/nodes/announce",
      g_config.token,
      String(),
      g_config.nodeId,
      body,
      responseCode,
      responseBody);
  feedWatchdog();
  g_nextAnnounceMs = nowMs + g_heartbeatIntervalMs;
  if (!transportOk) {
    if (nowMs - g_lastAnnounceErrorLogMs > 30000UL) {
      g_lastAnnounceErrorLogMs = nowMs;
      logLine("[announce] powerd unreachable; relay API remains available");
    }
    return;
  }
  if (responseCode == 401) {
    g_nextClockSyncMs = 0;
  }
  JsonDocument reply;
  const DeserializationError parseError =
      deserializeJson(reply, responseBody);
  if (responseCode != 200 || parseError || !reply.is<JsonObject>()) {
    if (nowMs - g_lastAnnounceErrorLogMs > 30000UL) {
      g_lastAnnounceErrorLogMs = nowMs;
      const char* error = reply["error"].is<const char*>()
                              ? reply["error"].as<const char*>()
                              : "heartbeat rejected";
      logLine(String("[announce] HTTP ") + responseCode + ": " + error);
    }
    return;
  }
  if (reply["next_heartbeat_ms"].is<long>()) {
    const long interval = reply["next_heartbeat_ms"].as<long>();
    if (interval >= 2000 && interval <= 60000) {
      g_heartbeatIntervalMs = static_cast<uint32_t>(interval);
      g_nextAnnounceMs = nowMs + g_heartbeatIntervalMs;
    }
  }
  if (nowMs - g_lastAnnounceErrorLogMs > 30000UL) {
    g_lastAnnounceErrorLogMs = nowMs;
    logLine("[announce] heartbeat accepted");
  }
}

void promoteCandidateIfNeeded() {
  if (!g_trialCandidate) {
    return;
  }
  String error;
  if (!saveNodeConfig(g_config, error)) {
    logLine(String("[wifi] connected to candidate but saving it failed: ") +
            error);
    return;
  }
  clearCandidateWifi();
  g_activeFallback = NodeConfig();
  g_trialCandidate = false;
  logLine("[wifi] candidate Wi-Fi connected and promoted to active config");
}

const char* wifiStatusLabel(wl_status_t status) {
  switch (status) {
    case WL_IDLE_STATUS:
      return "idle";
    case WL_NO_SSID_AVAIL:
      return "no_ssid";
    case WL_SCAN_COMPLETED:
      return "scan_done";
    case WL_CONNECTED:
      return "connected";
    case WL_CONNECT_FAILED:
      return "connect_failed";
    case WL_CONNECTION_LOST:
      return "connection_lost";
    case WL_DISCONNECTED:
      return "disconnected";
    default:
      return "unknown";
  }
}

void serviceStation(uint32_t nowMs) {
  if (WiFi.status() == WL_CONNECTED) {
    if (!g_wifiWasConnected) {
      g_wifiWasConnected = true;
      g_wifiEverConnected = true;
      logLine(String("[wifi] connected; ip=") + WiFi.localIP().toString());
      promoteCandidateIfNeeded();
      startMdns();
      g_nextClockSyncMs = 0;
      g_nextAnnounceMs = 0;
      if (!g_config.isEnrolled()) {
        g_nextEnrollMs = 0;
      }
    }
    serviceClockSync(nowMs);
    serviceEnrollment(nowMs);
    serviceAnnounce(nowMs);
    return;
  }

  if (g_wifiWasConnected) {
    g_wifiWasConnected = false;
    g_wifiCycleStartedMs = nowMs;
    g_lastWifiAttemptMs = nowMs;
    stopMdns();
    logLine("[wifi] connection lost; recovery timer started");
  }
  const uint32_t elapsed = nowMs - g_wifiCycleStartedMs;
  if (g_trialCandidate && elapsed >= kWifiAttemptTimeoutMs) {
    rollbackCandidateIfNeeded();
    startStationConnection(nowMs);
    return;
  }
  if (!g_trialCandidate && g_config.hasWifi() &&
      elapsed >= kPortalFallbackAfterMs) {
    enterPortalMode(true, "Wi-Fi connection timeout; opening temporary portal");
    return;
  }
  if (nowMs - g_lastWifiAttemptMs >= kWifiRetryIntervalMs) {
    g_lastWifiAttemptMs = nowMs;
    const wl_status_t status = WiFi.status();
    // Never deauthenticate an attempt that is still in progress: a forced
    // disconnect() aborts the 4-way handshake and surfaces as
    // WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT. esp_wifi_connect() while a connect is
    // already running is a no-op, so just nudge the driver.
    if (status != WL_CONNECTED) {
      WiFi.begin(g_config.wifiSsid.c_str(), g_config.wifiPassword.c_str());
      logLine(String("[wifi] retrying configured access point (status=") +
              wifiStatusLabel(status) + ")");
    }
  }
}

void printCliHelp() {
  logLine("Commands:");
  logLine("  help           show this help");
  logLine("  status         show node/network/relay status without secrets");
  logLine("  scan           list nearby 2.4GHz access points (drops the station link briefly)");
  logLine("  portal         open temporary provisioning AP (keeps config)");
  logLine("  reconnect      reconnect current Wi-Fi or leave temporary AP");
  logLine("  server [url]   show or change the management server origin");
  logLine("  wifi-reset     clear only Wi-Fi, keep enrolled node identity");
  logLine("  factory-reset  release relays, clear NVS and restart");
}

void printCliStatus() {
  logLine(String("firmware=") + kFirmwareVersion +
          " mode=" + (g_mode == RunMode::kAccessPoint ? "ap" : "sta") +
          " enrolled=" + (g_config.isEnrolled() ? "yes" : "no") +
          " portal=" + (g_portal.active() ? "active" : "inactive"));
  logLine(String("wifi_ssid=") +
          (g_config.hasWifi() ? g_config.wifiSsid : "<unset>") +
          " connected=" +
          (WiFi.status() == WL_CONNECTED ? "yes" : "no") +
          " ip=" +
          (g_mode == RunMode::kAccessPoint
               ? WiFi.softAPIP().toString()
               : WiFi.localIP().toString()) +
          " rssi=" +
          (WiFi.status() == WL_CONNECTED ? String(WiFi.RSSI()) : "n/a"));
  logLine(String("server_url=") +
          (g_config.serverUrl.isEmpty() ? "<unset>" : g_config.serverUrl) +
          " candidate_trial=" + (g_trialCandidate ? "yes" : "no"));
  if (!g_serverResolvedHost.isEmpty() &&
      static_cast<uint32_t>(g_serverResolvedIp) != 0) {
    logLine(String("server_resolved=") + g_serverResolvedHost + "->" +
            g_serverResolvedIp.toString());
  }
  // Length only, never the key itself: an empty or truncated passphrase shows up
  // here, which is the difference between a wrong password and an AP that
  // refuses the station.
  logLine(String("wifi_key_len=") +
          (g_config.wifiPassword.isEmpty()
               ? String("unset")
               : String(g_config.wifiPassword.length())));
  for (const ChannelSnapshot& channel : g_relays.snapshot()) {
    logLine(String("channel=") + channel.channel +
            " gpio=" + channel.gpio +
            " name=" + channel.name +
            " level=" + channel.level +
            " busy=" + (channel.busy ? "yes" : "no") +
            " pulses=" + String(static_cast<unsigned long long>(channel.pulses)));
  }
  const OtaSnapshot ota = g_ota.snapshot();
  logLine(String("ota_state=") + ota.state);
}

const char* authModeLabel(wifi_auth_mode_t mode) {
  switch (mode) {
    case WIFI_AUTH_OPEN:
      return "open";
    case WIFI_AUTH_WEP:
      return "wep";
    case WIFI_AUTH_WPA_PSK:
      return "wpa";
    case WIFI_AUTH_WPA2_PSK:
      return "wpa2";
    case WIFI_AUTH_WPA_WPA2_PSK:
      return "wpa/wpa2";
    case WIFI_AUTH_WPA3_PSK:
      return "wpa3";
    case WIFI_AUTH_WPA2_WPA3_PSK:
      return "wpa2/wpa3";
    default:
      return "other";
  }
}

// Diagnostic helper: association failures are otherwise only visible as
// WIFI_REASON_* codes, which cannot tell a missing AP from a bad password or a
// WPA3-only network. Scanning shows what the radio actually hears.
void printWifiScan() {
  logLine("[wifi] scanning; the station link is dropped for the duration of the scan");
  WiFi.disconnect(false, false);
  delay(50);
  const int found = WiFi.scanNetworks(false, true);
  if (found <= 0) {
    logLine("[wifi] scan found no access points");
  } else {
    for (int index = 0; index < found; ++index) {
      const bool configured =
          g_config.hasWifi() && WiFi.SSID(index) == g_config.wifiSsid;
      logLine(String("[wifi] ") + (configured ? "* " : "  ") + WiFi.SSID(index) +
              " rssi=" + String(WiFi.RSSI(index)) +
              " ch=" + String(WiFi.channel(index)) +
              " auth=" + authModeLabel(WiFi.encryptionType(index)));
    }
    logLine("[wifi] * marks the configured access point");
    WiFi.scanDelete();
  }
  g_lastWifiAttemptMs = millis();
}

void executeCliCommand(String line) {
  line.trim();
  if (line.isEmpty()) {
    return;
  }
  if (line == "help") {
    printCliHelp();
  } else if (line == "status") {
    printCliStatus();
  } else if (line == "scan") {
    printWifiScan();
  } else if (line == "portal") {
    if (g_portal.active()) {
      g_portalDeadlineMs =
          g_temporaryPortal ? millis() + kPortalTemporaryDurationMs : 0;
      logLine("[cli] provisioning portal is already active");
    } else {
      enterPortalMode(true, "serial CLI requested provisioning portal");
    }
  } else if (line == "reconnect") {
    if (g_mode == RunMode::kAccessPoint) {
      leavePortalMode(millis(), true);
    } else if (g_config.hasWifi()) {
      startStationConnection(millis());
      logLine("[cli] Wi-Fi reconnect started");
    } else {
      logLine("[cli] no Wi-Fi configured");
    }
  } else if (line == "server" || line.startsWith("server ")) {
    String argument = line.substring(6);
    argument.trim();
    if (argument.isEmpty()) {
      logLine(String("[cli] server_url=") +
              (g_config.serverUrl.isEmpty() ? "<unset>" : g_config.serverUrl));
    } else {
      const String url = normalizeServerUrl(argument);
      String error;
      if (!validateServerUrl(url, error)) {
        logLine(String("[cli] invalid server URL: ") + error);
      } else {
        g_config.serverUrl = url;
        if (!saveNodeConfig(g_config, error)) {
          logLine(String("[cli] unable to save server URL: ") + error);
        } else {
          forgetResolvedServerAddress();
          g_nextClockSyncMs = 0;
          g_nextAnnounceMs = 0;
          logLine(String("[cli] server_url saved: ") + url);
        }
      }
    }
  } else if (line == "wifi-reset") {
    if (!g_config.isEnrolled()) {
      logLine("[cli] node is not enrolled; use portal to provision or factory-reset");
    } else {
      clearCandidateWifi();
      g_config.wifiSsid = "";
      g_config.wifiPassword = "";
      String error;
      if (saveNodeConfig(g_config, error)) {
        logLine("[cli] Wi-Fi cleared; node identity and tokens preserved");
        enterPortalMode(false, "Wi-Fi reset requested from serial CLI");
      } else {
        logLine(String("[cli] unable to save Wi-Fi reset: ") + error);
      }
    }
  } else if (line == "factory-reset") {
    logLine("[cli] factory reset requested; clearing configuration");
    g_relays.releaseAll();
    clearCandidateWifi();
    clearNodeConfig();
    delay(120);
    ESP.restart();
  } else {
    logLine("[cli] unknown command; type help");
  }
}

void pollSerialCli() {
  while (Serial.available() > 0) {
    const int value = Serial.read();
    if (value < 0) {
      break;
    }
    const char ch = static_cast<char>(value);
    if (ch == '\r') {
      continue;
    }
    if (ch == '\n') {
      if (!g_cliOverflow) {
        executeCliCommand(g_cliLine);
      } else {
        logLine("[cli] command too long");
      }
      g_cliLine = "";
      g_cliOverflow = false;
      continue;
    }
    if (g_cliLine.length() < 127) {
      g_cliLine += ch;
    } else {
      g_cliOverflow = true;
    }
  }
}

void serviceBootButton(uint32_t nowMs) {
  if (g_bootResetTriggered) {
    return;
  }
  const bool pressed = digitalRead(kBootButtonGpio) == LOW;
  if (pressed && !g_bootButtonWasDown) {
    g_bootButtonWasDown = true;
    g_bootButtonDownAtMs = nowMs == 0 ? 1 : nowMs;
    return;
  }
  if (pressed) {
    if (nowMs - g_bootButtonDownAtMs >= kBootResetHoldMs) {
      g_bootResetTriggered = true;
      g_relays.releaseAll();
      clearCandidateWifi();
      clearNodeConfig();
      logLine("[boot] GPIO9 held for 5 seconds; NVS cleared");
      delay(120);
      ESP.restart();
    }
    return;
  }
  if (!g_bootButtonWasDown) {
    return;
  }
  g_bootButtonWasDown = false;
  const uint32_t heldMs = nowMs - g_bootButtonDownAtMs;
  if (heldMs < kBootButtonShortMinMs ||
      heldMs > kBootButtonShortMaxMs) {
    return;
  }
  if (g_portal.active()) {
    logLine("[boot] local portal is already active");
    return;
  }
  enterPortalMode(true, "GPIO9 short press requested temporary portal");
}

}  // namespace

void setup() {
  Serial.begin(115200);
  delay(150);

  String configError;
  const bool configured = loadNodeConfig(g_config, configError);
  if (configured && !g_config.channels.empty()) {
    String relayError;
    if (!g_relays.begin(g_config.channels, relayError)) {
      logLine(String("[relay] fatal startup error: ") + relayError);
      delay(1000);
      ESP.restart();
    }
  }

  if (configured) {
    logLine("[config] loaded from NVS");
  } else {
    logLine(String("[config] ") + configError);
  }

  const esp_err_t watchdogResult =
      esp_task_wdt_init(kWatchdogTimeoutMs / 1000, true);
  if (watchdogResult != ESP_OK) {
    logLine("[wdt] failed to initialize task watchdog");
    delay(1000);
    ESP.restart();
  }
  esp_task_wdt_add(nullptr);
  feedWatchdog();

  pinMode(kBootButtonGpio, INPUT_PULLUP);
  initStatusLed();
  g_ota.begin(g_relays);

  String webError;
  if (!g_api.begin(g_server,
                   g_config,
                   g_relays,
                   g_replayGuard,
                   g_ota,
                   webError)) {
    logLine(String("[http] failed to attach node API: ") + webError);
  }
  if (!g_portal.attach(g_server, g_config, g_relays, webError)) {
    logLine(String("[http] failed to attach local management: ") + webError);
  }

  CandidateWifi candidate;
  String candidateError;
  const bool hasCandidate =
      configured && g_config.hasWifi() &&
      loadCandidateWifi(candidate, candidateError);
  if (!candidateError.isEmpty()) {
    logLine(String("[wifi] ") + candidateError);
    clearCandidateWifi();
  }

  if (configured) {
    g_relays.startGuardTask();
  }

  if (!configured || !g_config.hasWifi()) {
    enterPortalMode(
        false,
        configured ? "Wi-Fi credentials are cleared"
                   : "node is not provisioned");
  } else if (hasCandidate) {
    g_activeFallback = g_config;
    g_config.wifiSsid = candidate.ssid;
    g_config.wifiPassword = candidate.password;
    g_trialCandidate = true;
    logLine("[wifi] trying candidate Wi-Fi; previous config retained in NVS");
    startStationConnection(millis());
  } else {
    startStationConnection(millis());
  }

  g_server.begin();
  if (g_mode == RunMode::kAccessPoint) {
    startMdns();
  }
  confirmRunningOtaImage();
  logLine(String("[system] PowerNode firmware ") + kFirmwareVersion + " ready");
}

void loop() {
  const uint32_t nowMs = millis();
  feedWatchdog();
  g_api.setPortalActive(g_portal.active());
  serviceBootButton(nowMs);
  pollSerialCli();
  performScheduledRestart(nowMs);
  g_relays.tick();

  if (g_mode == RunMode::kAccessPoint) {
    g_portal.loop();
    if (g_portal.takeExitPortalRequest()) {
      leavePortalMode(nowMs, true);
    } else if (g_temporaryPortal && g_config.hasWifi() &&
               g_portalDeadlineMs != 0 &&
               static_cast<int32_t>(nowMs - g_portalDeadlineMs) >= 0) {
      logLine("[provisioning] temporary AP timed out; restoring Wi-Fi");
      leavePortalMode(nowMs, false);
    }
  } else {
    g_api.loop();
    serviceStation(nowMs);
  }

  if (g_mode == RunMode::kAccessPoint) {
    updateStatusLed(nowMs, 350, false);
  } else if (WiFi.status() != WL_CONNECTED) {
    updateStatusLed(nowMs, 150, false);
  } else if (g_ota.snapshot().state == "downloading") {
    updateStatusLed(nowMs, 100, false);
  } else {
    updateStatusLed(nowMs, 0, true);
  }
}
