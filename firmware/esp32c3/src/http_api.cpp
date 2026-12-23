#include "http_api.h"

#include "auth_guard.h"
#include "clock_util.h"
#include "config_store.h"

#include <ArduinoJson.h>
#include <WiFi.h>

namespace powernode {

namespace {

bool parseChannel(JsonObjectConst object, uint16_t& channel) {
  JsonVariantConst value = object["channel"];
  if (!value.is<long>()) {
    return false;
  }
  const long parsed = value.as<long>();
  if (parsed < 0 || parsed >= static_cast<long>(kMaxChannels)) {
    return false;
  }
  channel = static_cast<uint16_t>(parsed);
  return true;
}

bool parseDuration(JsonObjectConst object, uint32_t& duration) {
  JsonVariantConst value = object["duration_ms"];
  if (!value.is<long>()) {
    return false;
  }
  const long parsed = value.as<long>();
  if (parsed < 0 || parsed > 600000L) {
    return false;
  }
  duration = static_cast<uint32_t>(parsed);
  return true;
}

bool parseRequestId(JsonObjectConst object, String& requestId) {
  JsonVariantConst value = object["request_id"];
  if (!value.is<const char*>()) {
    return false;
  }
  requestId = String(value.as<const char*>());
  if (requestId.isEmpty() || requestId.length() > 128) {
    return false;
  }
  for (size_t i = 0; i < requestId.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(requestId[i]);
    if (ch < 0x21 || ch > 0x7e) {
      return false;
    }
  }
  return true;
}

bool validSsid(const String& ssid) {
  if (ssid.isEmpty() || ssid.length() > 32) {
    return false;
  }
  for (size_t i = 0; i < ssid.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(ssid[i]);
    if (ch < 0x20 || ch == 0x7f) {
      return false;
    }
  }
  return true;
}

bool validWifiPassword(const String& password) {
  if (!password.isEmpty() &&
      (password.length() < 8 || password.length() > 64)) {
    return false;
  }
  for (size_t i = 0; i < password.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(password[i]);
    if (ch < 0x20 || ch == 0x7f) {
      return false;
    }
  }
  return true;
}

bool validSha256(const String& value) {
  if (value.length() != 64) {
    return false;
  }
  for (size_t i = 0; i < value.length(); ++i) {
    const char ch = value[i];
    if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) {
      return false;
    }
  }
  return true;
}

}  // namespace

bool NodeHttpApi::begin(WebServer& server,
                        NodeConfig& config,
                        RelayManager& relays,
                        ReplayGuard& replayGuard,
                        OtaManager& ota,
                        String& error) {
  error = "";
  server_ = &server;
  config_ = &config;
  relays_ = &relays;
  replayGuard_ = &replayGuard;
  ota_ = &ota;

  static const char* kCollectedHeaders[] = {
      "X-Node-Id",
      "X-Timestamp",
      "X-Nonce",
      "X-Signature",
      "Content-Length",
      "Cookie"};
  server_->collectHeaders(
      kCollectedHeaders,
      sizeof(kCollectedHeaders) / sizeof(kCollectedHeaders[0]));

  server_->on("/health", HTTP_GET, [this]() { handleHealth(); });
  server_->on("/status", HTTP_GET, [this]() { handleStatus(); });
  server_->on("/power/pulse", HTTP_POST, [this]() { handlePowerPulse(); });
  server_->on("/reset/pulse", HTTP_POST, [this]() { handleResetPulse(); });
  server_->on("/force-off", HTTP_POST, [this]() { handleForceOff(); });
  server_->on("/relay/release", HTTP_POST, [this]() { handleRelease(); });
  server_->on("/relay/config", HTTP_POST, [this]() { handleRelayConfig(); });
  server_->on("/wifi", HTTP_POST, [this]() { handleWifiUpdate(); });
  server_->on("/ota", HTTP_POST, [this]() { handleOtaStart(); });
  server_->on("/ota/status", HTTP_GET, [this]() { handleOtaStatus(); });
  active_ = true;
  return true;
}

void NodeHttpApi::loop() {
  if (active_ && server_ != nullptr) {
    server_->handleClient();
  }
}

void NodeHttpApi::sendJson(int status, const String& payload) {
  server_->sendHeader("Cache-Control", "no-store");
  server_->sendHeader("X-Content-Type-Options", "nosniff");
  server_->send(status, "application/json", payload);
}

String NodeHttpApi::failurePayload(const char* code,
                                   const char* message,
                                   const String& requestId,
                                   int channel,
                                   uint64_t busyUntilReportMs) const {
  JsonDocument document;
  document["ok"] = false;
  if (!requestId.isEmpty()) {
    document["request_id"] = requestId;
  }
  if (channel >= 0) {
    document["channel"] = channel;
  }
  if (busyUntilReportMs > 0) {
    document["busy_until_ms"] = busyUntilReportMs;
  }
  document["code"] = code;
  document["error"] = message;
  String payload;
  serializeJson(document, payload);
  return payload;
}

void NodeHttpApi::sendError(int status,
                            const char* code,
                            const char* message,
                            const String& requestId,
                            int channel,
                            uint64_t busyUntilReportMs) {
  sendJson(status,
           failurePayload(
               code, message, requestId, channel, busyUntilReportMs));
  Serial.printf("[http] %s %s -> %d (%s)\n",
                status >= 400 ? "reject" : "ok",
                server_->uri().c_str(),
                status,
                code);
}

void NodeHttpApi::sendAuthError(const AuthResult& auth) {
  sendError(auth.status, auth.code, auth.message);
}

bool NodeHttpApi::readRequestBody(String& body, bool& tooLarge) {
  tooLarge = false;
  body = String();
  const String contentLengthText = server_->header("Content-Length");
  if (!contentLengthText.isEmpty()) {
    long length = 0;
    for (size_t i = 0; i < contentLengthText.length(); ++i) {
      const char ch = contentLengthText[i];
      if (ch < '0' || ch > '9') {
        tooLarge = true;
        return false;
      }
      if (length > 100000L) {
        tooLarge = true;
        return false;
      }
      length = length * 10 + (ch - '0');
    }
    if (length > static_cast<long>(kMaxBodyBytes)) {
      tooLarge = true;
      return false;
    }
  }
  if (server_->hasArg("plain")) {
    body = server_->arg("plain");
  }
  if (body.length() > kMaxBodyBytes) {
    tooLarge = true;
    return false;
  }
  return true;
}

bool NodeHttpApi::authenticate(const String& method,
                               const String& path,
                               const String& body,
                               bool forceToken) {
  if (server_ == nullptr || config_ == nullptr || replayGuard_ == nullptr) {
    return false;
  }
  const AuthResult auth = authenticateSignedRequest(
      *server_, *config_, *replayGuard_, method, path, body, forceToken);
  if (!auth.ok) {
    sendAuthError(auth);
    return false;
  }
  return true;
}

void NodeHttpApi::handleHealth() {
  JsonDocument document;
  document["ok"] = true;
  document["firmware"] = kFirmwareVersion;
  document["uptime_ms"] = uptimeMs();
  String payload;
  serializeJson(document, payload);
  sendJson(200, payload);
}

void NodeHttpApi::handleStatus() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  const AuthResult auth = authenticateSignedRequest(
      *server_,
      *config_,
      *replayGuard_,
      "GET",
      "/status",
      String(),
      false);
  if (!auth.ok) {
    sendAuthError(auth);
    return;
  }

  JsonDocument document;
  document["ok"] = true;
  document["node_id"] = config_->nodeId;
  document["name"] = config_->nodeName;
  document["firmware"] = kFirmwareVersion;
  document["ip"] = WiFi.localIP().toString();
  document["mac"] = WiFi.macAddress();
  document["rssi"] = WiFi.RSSI();
  document["wifi_ssid"] = config_->wifiSsid;
  document["portal_active"] = portalActive_;
  document["uptime_ms"] = uptimeMs();
  document["max_pulse_ms"] = kMaxShortPulseMs;
  JsonObject wdt = document["wdt"].to<JsonObject>();
  wdt["enabled"] = true;
  wdt["timeout_ms"] = kWatchdogTimeoutMs;
  JsonArray ports = document["ports"].to<JsonArray>();
  JsonObject httpPort = ports.add<JsonObject>();
  httpPort["port"] = 80;
  httpPort["transport"] = "tcp";
  httpPort["service"] = "http";
  httpPort["state"] = "listening";
  JsonArray channelArray = document["channels"].to<JsonArray>();
  for (const ChannelSnapshot& channel : relays_->snapshot()) {
    JsonObject item = channelArray.add<JsonObject>();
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
  const std::vector<ChannelSnapshot> channelSnapshots = relays_->snapshot();
  JsonArray gpioArray = document["gpios"].to<JsonArray>();
  for (const GpioCapability& capability : gpioCapabilities()) {
    JsonObject item = gpioArray.add<JsonObject>();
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
  String payload;
  serializeJson(document, payload);
  sendJson(200, payload);
}

void NodeHttpApi::handlePowerPulse() {
  handleShortPulse("/power/pulse", false);
}

void NodeHttpApi::handleResetPulse() {
  handleShortPulse("/reset/pulse", true);
}

void NodeHttpApi::handleShortPulse(const String& path, bool resetOnly) {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", path, body, false)) {
    return;
  }

  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  JsonObjectConst object = document.as<JsonObjectConst>();
  uint16_t channel = 0;
  uint32_t durationMs = 0;
  String requestId;
  if (!parseChannel(object, channel) || !parseDuration(object, durationMs) ||
      !parseRequestId(object, requestId)) {
    sendError(
        400,
        "INVALID_REQUEST",
        "channel, duration_ms and request_id must be valid");
    return;
  }

  int expectedActiveLevel = -1;
  if (!resetOnly) {
    JsonVariantConst activeValue = object["active_level"];
    if (!activeValue.is<int>()) {
      sendError(
          400,
          "ACTIVE_LEVEL_MISMATCH",
          "active_level must be an integer for power pulse",
          requestId,
          channel);
      return;
    }
    expectedActiveLevel = activeValue.as<int>();
    if (expectedActiveLevel < 0 || expectedActiveLevel > 1) {
      sendError(
          400,
          "ACTIVE_LEVEL_MISMATCH",
          "active_level must be 0 or 1",
          requestId,
          channel);
      return;
    }
  }

  const String fingerprint = path + "\n" + sha256Hex(body);
  const uint64_t nowUptime = uptimeMs();
  String cachedReply;
  const RequestLookupResult lookup = replayGuard_->lookupRequest(
      requestId, fingerprint, nowUptime, cachedReply);
  if (lookup == RequestLookupResult::kMatch) {
    sendJson(200, cachedReply);
    return;
  }
  if (lookup == RequestLookupResult::kConflict) {
    sendError(409,
              "REQUEST_ID_REUSED",
              "request_id was already used with a different request",
              requestId,
              channel);
    return;
  }
  if (!replayGuard_->hasRequestCapacity(nowUptime)) {
    sendError(
        503, "REPLAY_CACHE_FULL", "request id cache is full", requestId, channel);
    return;
  }

  const StartOutcome outcome = relays_->startPulse(
      channel, durationMs, expectedActiveLevel, PulseMode::kShortPulse);
  if (outcome.status != StartStatus::kOk) {
    const int status = responseStatusFor(outcome.status);
    const char* code = "RELAY_FAULT";
    const char* message = "relay driver rejected request";
    switch (outcome.status) {
      case StartStatus::kNotFound:
        code = "CHANNEL_NOT_FOUND";
        message = "relay channel does not exist";
        break;
      case StartStatus::kBusy:
        code = "CHANNEL_BUSY";
        message = "relay channel is busy";
        break;
      case StartStatus::kActiveLevelMismatch:
        code = "ACTIVE_LEVEL_MISMATCH";
        message = "active_level does not match channel configuration";
        break;
      case StartStatus::kOutOfRange:
        code = resetOnly ? "PULSE_OUT_OF_RANGE" : "PULSE_OUT_OF_RANGE";
        message = "duration_ms is outside the allowed pulse range";
        break;
      default:
        break;
    }
    sendError(status,
              code,
              message,
              requestId,
              static_cast<int>(channel),
              outcome.busyUntilReportMs);
    return;
  }

  JsonDocument reply;
  reply["ok"] = true;
  reply["request_id"] = requestId;
  reply["channel"] = channel;
  reply["applied_ms"] = outcome.appliedMs;
  reply["scheduled"] = true;
  reply["busy_until_ms"] = outcome.busyUntilReportMs;
  String payload;
  serializeJson(reply, payload);
  replayGuard_->storeRequest(requestId, fingerprint, payload, nowUptime);
  sendJson(200, payload);
}

void NodeHttpApi::handleForceOff() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", "/force-off", body, true)) {
    return;
  }

  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  JsonObjectConst object = document.as<JsonObjectConst>();
  uint16_t channel = 0;
  uint32_t durationMs = 0;
  String requestId;
  if (!parseChannel(object, channel) || !parseDuration(object, durationMs) ||
      !parseRequestId(object, requestId)) {
    sendError(
        400,
        "INVALID_REQUEST",
        "channel, duration_ms and request_id must be valid");
    return;
  }
  if (durationMs < kMinForceOffMs || durationMs > kMaxForceOffMs) {
    sendError(400,
              "HOLD_OUT_OF_RANGE",
              "force-off duration_ms must be between 4000 and 6000",
              requestId,
              channel);
    return;
  }

  const String fingerprint = String("/force-off\n") + sha256Hex(body);
  const uint64_t nowUptime = uptimeMs();
  String cachedReply;
  const RequestLookupResult lookup = replayGuard_->lookupRequest(
      requestId, fingerprint, nowUptime, cachedReply);
  if (lookup == RequestLookupResult::kMatch) {
    sendJson(200, cachedReply);
    return;
  }
  if (lookup == RequestLookupResult::kConflict) {
    sendError(409,
              "REQUEST_ID_REUSED",
              "request_id was already used with a different request",
              requestId,
              channel);
    return;
  }
  if (!replayGuard_->hasRequestCapacity(nowUptime)) {
    sendError(
        503, "REPLAY_CACHE_FULL", "request id cache is full", requestId, channel);
    return;
  }

  const StartOutcome outcome =
      relays_->startPulse(channel, durationMs, -1, PulseMode::kForceOff);
  if (outcome.status != StartStatus::kOk) {
    const int status = responseStatusFor(outcome.status);
    const char* code = "RELAY_FAULT";
    const char* message = "relay driver rejected request";
    if (outcome.status == StartStatus::kNotFound) {
      code = "CHANNEL_NOT_FOUND";
      message = "relay channel does not exist";
    } else if (outcome.status == StartStatus::kBusy) {
      code = "CHANNEL_BUSY";
      message = "relay channel is busy";
    } else if (outcome.status == StartStatus::kOutOfRange) {
      code = "HOLD_OUT_OF_RANGE";
      message = "force-off hold is outside the allowed range";
    }
    sendError(status,
              code,
              message,
              requestId,
              static_cast<int>(channel),
              outcome.busyUntilReportMs);
    return;
  }

  JsonDocument reply;
  reply["ok"] = true;
  reply["request_id"] = requestId;
  reply["channel"] = channel;
  reply["applied_ms"] = outcome.appliedMs;
  reply["scheduled"] = true;
  reply["busy_until_ms"] = outcome.busyUntilReportMs;
  String payload;
  serializeJson(reply, payload);
  replayGuard_->storeRequest(requestId, fingerprint, payload, nowUptime);
  sendJson(200, payload);
}

void NodeHttpApi::handleRelease() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", "/relay/release", body, false)) {
    return;
  }
  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  uint16_t channel = 0;
  if (!parseChannel(document.as<JsonObjectConst>(), channel)) {
    sendError(400, "INVALID_REQUEST", "channel must be between 0 and 15");
    return;
  }
  if (!relays_->release(channel)) {
    sendError(404, "CHANNEL_NOT_FOUND", "relay channel does not exist");
    return;
  }
  JsonDocument reply;
  reply["ok"] = true;
  reply["channel"] = channel;
  String payload;
  serializeJson(reply, payload);
  sendJson(200, payload);
}

void NodeHttpApi::handleRelayConfig() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", "/relay/config", body, false)) {
    return;
  }
  if (!config_->isEnrolled()) {
    sendError(409,
              "NODE_NOT_ENROLLED",
              "relay configuration requires an enrolled node");
    return;
  }

  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  JsonObjectConst object = document.as<JsonObjectConst>();
  JsonVariantConst confirmValue = object["confirm"];
  if (!confirmValue.is<bool>() || !confirmValue.as<bool>()) {
    sendError(400,
              "CONFIRM_REQUIRED",
              "confirm=true is required to rewrite the relay channel table");
    return;
  }
  JsonVariantConst channelsValue = object["channels"];
  if (!channelsValue.is<JsonArray>()) {
    sendError(400, "INVALID_CHANNELS", "channels must be a JSON array");
    return;
  }
  String channelsText;
  serializeJson(channelsValue, channelsText);

  std::vector<ChannelConfig> channels;
  String error;
  if (!parseChannelsJson(channelsText, channels, error)) {
    sendError(422, "INVALID_CHANNELS", error.c_str());
    return;
  }
  if (!validateChannelList(channels, error)) {
    sendError(422, "INVALID_CHANNELS", error.c_str());
    return;
  }
  if (relays_->anyBusy()) {
    sendError(409,
              "CHANNEL_BUSY",
              "release all relays before rewriting the channel table");
    return;
  }
  if (relays_->otaLocked()) {
    sendError(409, "OTA_LOCKED", "relay configuration is locked during OTA");
    return;
  }
  NodeConfig candidate = *config_;
  candidate.channels = channels;
  if (!validateNodeConfig(candidate, error)) {
    sendError(422, "INVALID_CHANNELS", error.c_str());
    return;
  }

  const std::vector<ChannelConfig> previous = config_->channels;
  String relayError;
  if (!relays_->begin(channels, relayError)) {
    sendError(500, "RELAY_INIT_FAILED", relayError.c_str());
    return;
  }
  String saveError;
  if (!saveNodeConfig(candidate, saveError)) {
    String rollbackError;
    relays_->begin(previous, rollbackError);
    sendError(500, "CONFIG_SAVE_FAILED", saveError.c_str());
    return;
  }
  *config_ = candidate;

  JsonDocument reply;
  reply["ok"] = true;
  reply["firmware"] = kFirmwareVersion;
  JsonArray applied = reply["channels"].to<JsonArray>();
  for (const ChannelConfig& channel : channels) {
    JsonObject item = applied.add<JsonObject>();
    item["channel"] = channel.channel;
    item["gpio"] = channel.gpio;
    item["name"] = channel.name;
    item["idle_level"] = channel.idleLevel;
    item["active_level"] = channel.activeLevel;
    item["pulse_ms"] = channel.pulseMs;
    item["max_pulse_ms"] = channel.maxPulseMs;
  }
  String payload;
  serializeJson(reply, payload);
  sendJson(200, payload);
  Serial.printf("[relay] channel table replaced: %u channels\n",
                static_cast<unsigned>(channels.size()));
}

bool NodeHttpApi::restartDue(uint32_t nowMs) const {
  return restartScheduled_ &&
         static_cast<int32_t>(nowMs - restartAtMs_) >= 0;
}

void NodeHttpApi::handleWifiUpdate() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", "/wifi", body, false)) {
    return;
  }
  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  JsonObjectConst object = document.as<JsonObjectConst>();
  JsonVariantConst ssidValue = object["ssid"];
  JsonVariantConst passwordValue = object["password"];
  String requestId;
  if (!ssidValue.is<const char*>() ||
      (!passwordValue.isNull() && !passwordValue.is<const char*>()) ||
      !parseRequestId(object, requestId)) {
    sendError(400,
              "INVALID_WIFI_REQUEST",
              "ssid, password and request_id must be valid");
    return;
  }
  const String ssid = String(ssidValue.as<const char*>());
  const String password = passwordValue.isNull()
                              ? String()
                              : String(passwordValue.as<const char*>());
  if (!validSsid(ssid) || !validWifiPassword(password)) {
    sendError(
        400,
        "INVALID_WIFI_REQUEST",
        "ssid must be 1..32 bytes and password empty or 8..64 bytes");
    return;
  }
  if (relays_->anyBusy()) {
    sendError(409,
              "RELAY_BUSY",
              "a relay pulse is active; retry Wi-Fi update later",
              requestId);
    return;
  }
  CandidateWifi candidate;
  candidate.ssid = ssid;
  candidate.password = password;
  String error;
  if (!saveCandidateWifi(candidate, error)) {
    sendError(500, "NVS_WRITE_FAILED", error.c_str(), requestId);
    return;
  }
  restartAtMs_ = millis() + 1500;
  restartScheduled_ = true;

  JsonDocument reply;
  reply["ok"] = true;
  reply["request_id"] = requestId;
  reply["accepted"] = true;
  reply["state"] = "trial_pending";
  reply["candidate_saved"] = true;
  reply["active_config_preserved"] = true;
  reply["message"] =
      "candidate Wi-Fi saved; node will restart and roll back on failure";
  String payload;
  serializeJson(reply, payload);
  sendJson(200, payload);
}

void NodeHttpApi::handleOtaStart() {
  if (server_ == nullptr || config_ == nullptr || relays_ == nullptr ||
      replayGuard_ == nullptr || ota_ == nullptr) {
    return;
  }
  String body;
  bool tooLarge = false;
  if (!readRequestBody(body, tooLarge)) {
    if (tooLarge) {
      sendError(413, "PAYLOAD_TOO_LARGE", "request body exceeds 4096 bytes");
    }
    return;
  }
  if (!authenticate("POST", "/ota", body, false)) {
    return;
  }
  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, body);
  if (parseError || !document.is<JsonObject>()) {
    sendError(400, "INVALID_JSON", "invalid JSON request body");
    return;
  }
  JsonObjectConst object = document.as<JsonObjectConst>();
  JsonVariantConst versionValue = object["version"];
  JsonVariantConst sizeValue = object["size_bytes"];
  JsonVariantConst shaValue = object["sha256"];
  JsonVariantConst urlValue = object["url"];
  String requestId;
  if (!versionValue.is<const char*>() || !sizeValue.is<long>() ||
      !shaValue.is<const char*>() || !urlValue.is<const char*>() ||
      !parseRequestId(object, requestId)) {
    sendError(400,
              "INVALID_OTA_REQUEST",
              "version, size_bytes, sha256, url and request_id are required",
              requestId);
    return;
  }
  const String version = String(versionValue.as<const char*>());
  const String sha256 = String(shaValue.as<const char*>());
  const String url = String(urlValue.as<const char*>());
  const long sizeBytes = sizeValue.as<long>();
  if (sizeBytes <= 0 ||
      static_cast<uint32_t>(sizeBytes) < kOtaMinImageBytes ||
      static_cast<uint32_t>(sizeBytes) > kOtaMaxImageBytes) {
    sendError(400,
              "OTA_SIZE_INVALID",
              "firmware size is outside the supported OTA slot range",
              requestId);
    return;
  }
  if (!validSha256(sha256)) {
    sendError(400,
              "OTA_SHA256_INVALID",
              "sha256 must be 64 lowercase hexadecimal characters",
              requestId);
    return;
  }
  const int downloadPath = url.indexOf("/api/v1/firmware/download/");
  if ((!url.startsWith("http://") && !url.startsWith("https://")) ||
      downloadPath < 0 || url.length() > 512) {
    sendError(400,
              "OTA_URL_INVALID",
              "OTA URL must target the server firmware download endpoint",
              requestId);
    return;
  }
  if (version.isEmpty() || version.length() > 64) {
    sendError(400, "OTA_VERSION_INVALID", "version is invalid", requestId);
    return;
  }
  String error;
  if (!ota_->start(url,
                   version,
                   static_cast<uint32_t>(sizeBytes),
                   sha256,
                   requestId,
                   error)) {
    sendError(409, "OTA_REJECTED", error.c_str(), requestId);
    return;
  }
  JsonDocument reply;
  reply["ok"] = true;
  reply["request_id"] = requestId;
  reply["state"] = "downloading";
  reply["accepted"] = true;
  reply["message"] = "OTA download scheduled";
  String payload;
  serializeJson(reply, payload);
  sendJson(200, payload);
}

void NodeHttpApi::handleOtaStatus() {
  if (server_ == nullptr || config_ == nullptr || replayGuard_ == nullptr ||
      ota_ == nullptr) {
    return;
  }
  const AuthResult auth = authenticateSignedRequest(
      *server_,
      *config_,
      *replayGuard_,
      "GET",
      "/ota/status",
      String(),
      false);
  if (!auth.ok) {
    sendAuthError(auth);
    return;
  }
  const OtaSnapshot snapshot = ota_->snapshot();
  JsonDocument reply;
  reply["ok"] = true;
  reply["state"] = snapshot.state;
  reply["message"] = snapshot.message;
  reply["version"] = snapshot.version;
  reply["request_id"] = snapshot.requestId;
  reply["downloaded_bytes"] = snapshot.downloaded;
  reply["total_bytes"] = snapshot.total;
  String payload;
  serializeJson(reply, payload);
  sendJson(200, payload);
}

uint16_t NodeHttpApi::responseStatusFor(StartStatus status) const {
  switch (status) {
    case StartStatus::kOk:
      return 200;
    case StartStatus::kNotFound:
      return 404;
    case StartStatus::kBusy:
      return 409;
    case StartStatus::kActiveLevelMismatch:
    case StartStatus::kOutOfRange:
      return 400;
    case StartStatus::kFault:
      return 500;
  }
  return 500;
}

}  // namespace powernode
