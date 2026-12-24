#include "provisioning_portal.h"

#include "clock_util.h"
#include "config_store.h"
#include "net_utils.h"

#include <ArduinoJson.h>
#include <WiFi.h>
#include <esp_task_wdt.h>

#include <algorithm>
#include <vector>

namespace powernode {

namespace {

constexpr uint8_t kMaxFailedLogins = 5;
constexpr uint32_t kLoginLockoutMs = 60000;
constexpr size_t kMaxWifiScanResults = 20;
constexpr uint32_t kWifiScanMaxMsPerChannel = 120;

struct ScannedWifi {
  String ssid;
  int32_t rssi = 0;
  uint8_t channel = 0;
  wifi_auth_mode_t auth = WIFI_AUTH_OPEN;
};

const char* wifiAuthLabel(wifi_auth_mode_t auth) {
  switch (auth) {
    case WIFI_AUTH_OPEN:
      return "open";
    case WIFI_AUTH_WEP:
      return "WEP";
    case WIFI_AUTH_WPA_PSK:
      return "WPA";
    case WIFI_AUTH_WPA2_PSK:
      return "WPA2";
    case WIFI_AUTH_WPA_WPA2_PSK:
      return "WPA/WPA2";
    case WIFI_AUTH_WPA2_ENTERPRISE:
      return "WPA2-Enterprise";
    case WIFI_AUTH_WPA3_PSK:
      return "WPA3";
    case WIFI_AUTH_WPA2_WPA3_PSK:
      return "WPA2/WPA3";
    case WIFI_AUTH_WAPI_PSK:
      return "WAPI";
    default:
      return "secured";
  }
}

bool constantTimeEqual(const String& left, const String& right) {
  if (left.length() != right.length()) {
    return false;
  }
  uint8_t difference = 0;
  for (size_t i = 0; i < left.length(); ++i) {
    difference |= static_cast<uint8_t>(left[i] ^ right[i]);
  }
  return difference == 0;
}

String randomSessionToken() {
  static const char* kHex = "0123456789abcdef";
  String token;
  token.reserve(32);
  for (int i = 0; i < 4; ++i) {
    uint32_t value = esp_random();
    for (int shift = 28; shift >= 0; shift -= 4) {
      token += kHex[(value >> shift) & 0x0f];
    }
  }
  return token;
}

String cookieValue(const String& cookieHeader, const String& name) {
  int start = 0;
  while (start < static_cast<int>(cookieHeader.length())) {
    int end = cookieHeader.indexOf(';', start);
    if (end < 0) {
      end = cookieHeader.length();
    }
    String pair = cookieHeader.substring(start, end);
    pair.trim();
    const int separator = pair.indexOf('=');
    if (separator > 0 && pair.substring(0, separator) == name) {
      return pair.substring(separator + 1);
    }
    start = end + 1;
  }
  return String();
}

}  // namespace

bool ProvisioningPortal::attach(WebServer& server,
                                NodeConfig& config,
                                RelayManager& relays,
                                String& error) {
  error = "";
  server_ = &server;
  existing_ = &config;
  relays_ = &relays;

  uint64_t mac = ESP.getEfuseMac();
  char suffix[8];
  snprintf(suffix, sizeof(suffix), "%06X",
           static_cast<unsigned int>(mac & 0xFFFFFFULL));
  apSsid_ = String("PowerNode-") + suffix;
  String lowerSuffix = String(suffix);
  lowerSuffix.toLowerCase();
  mdnsHostname_ = String("powernode-") + lowerSuffix;

  if (existing_->hasWifi()) {
    lastSsid_ = existing_->wifiSsid;
  } else {
    lastSsid_ = "";
  }
  lastName_ = existing_->nodeName.isEmpty() ? "PowerNode" : existing_->nodeName;
  lastServerUrl_ = existing_->serverUrl.isEmpty()
                       ? String(kDefaultServerUrl)
                       : existing_->serverUrl;
  lastEnrollmentTokenId_ = existing_->enrollmentTokenId;
  lastCidrs_ = "";
  for (size_t i = 0; i < existing_->allowCidrs.size(); ++i) {
    if (i > 0) {
      lastCidrs_ += ", ";
    }
    lastCidrs_ += existing_->allowCidrs[i];
  }
  const std::vector<ChannelConfig>& currentChannels =
      existing_->channels.empty() ? defaultChannels() : existing_->channels;
  lastChannels_ = channelsToJson(currentChannels, true);

  server_->on("/", HTTP_GET, [this]() { handleRoot(); });
  server_->on("/manage", HTTP_GET, [this]() { handleManage(); });
  server_->on("/manage/login", HTTP_POST, [this]() { handleLogin(); });
  server_->on("/manage/logout", HTTP_POST, [this]() { handleLogout(); });
  server_->on(
      "/manage/status", HTTP_GET, [this]() { handleManageStatus(); });
  server_->on(
      "/manage/wifi-scan", HTTP_GET, [this]() { handleWifiScan(); });
  server_->on(
      "/manage/config", HTTP_POST, [this]() { handleManageConfig(); });
  server_->on(
      "/manage/server", HTTP_POST, [this]() { handleManageServer(); });
  server_->on(
      "/manage/wifi-reset", HTTP_POST, [this]() { handleWifiReset(); });
  server_->on(
      "/manage/portal/exit", HTTP_POST, [this]() { handleExitPortal(); });
  server_->onNotFound([this]() { handleNotFound(); });
  active_ = true;
  return true;
}

bool ProvisioningPortal::startAccessPoint(String& error) {
  error = "";
  if (server_ == nullptr) {
    error = "portal is not attached";
    return false;
  }
  WiFi.persistent(false);
  WiFi.mode(WIFI_AP);
  WiFi.setSleep(false);
  if (!WiFi.softAP(apSsid_.c_str(), nullptr, 1, false, 4)) {
    error = "failed to start provisioning access point";
    return false;
  }
  delay(100);
  dns_.setErrorReplyCode(DNSReplyCode::NoError);
  dns_.start(53, "*", WiFi.softAPIP());
  portalActive_ = true;
  return true;
}

void ProvisioningPortal::stopAccessPoint() {
  if (!portalActive_) {
    return;
  }
  dns_.stop();
  WiFi.softAPdisconnect(true);
  portalActive_ = false;
}

void ProvisioningPortal::loop() {
  if (!active_ || server_ == nullptr) {
    return;
  }
  if (portalActive_) {
    dns_.processNextRequest();
  }
  server_->handleClient();
}

bool ProvisioningPortal::restartDue(uint32_t nowMs) const {
  return restartScheduled_ &&
         static_cast<int32_t>(nowMs - restartAtMs_) >= 0;
}

bool ProvisioningPortal::takeExitPortalRequest() {
  const bool requested = exitPortalRequested_;
  exitPortalRequested_ = false;
  return requested;
}

void ProvisioningPortal::scheduleRestart(uint32_t delayMs) {
  restartAtMs_ = millis() + delayMs;
  restartScheduled_ = true;
}

void ProvisioningPortal::refreshSession() {
  if (!adminSession_.isEmpty()) {
    sessionExpiresAtMs_ = millis() + kAdminSessionTimeoutMs;
  }
}

bool ProvisioningPortal::authorized() {
  if (server_ == nullptr || adminSession_.isEmpty()) {
    return false;
  }
  const uint32_t nowMs = millis();
  if (static_cast<int32_t>(nowMs - sessionExpiresAtMs_) >= 0) {
    adminSession_ = "";
    sessionExpiresAtMs_ = 0;
    return false;
  }
  const String supplied =
      cookieValue(server_->header("Cookie"), "powernode_admin");
  if (!constantTimeEqual(adminSession_, supplied)) {
    return false;
  }
  refreshSession();
  return true;
}

void ProvisioningPortal::setSessionCookie(const String& token,
                                          uint32_t maxAgeSeconds) {
  String cookie = String("powernode_admin=") + token +
                  "; Path=/; HttpOnly; SameSite=Strict; Max-Age=" +
                  String(maxAgeSeconds);
  server_->sendHeader("Set-Cookie", cookie);
}

void ProvisioningPortal::clearSessionCookie() {
  server_->sendHeader(
      "Set-Cookie",
      "powernode_admin=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
}

void ProvisioningPortal::sendHtml(int status, const String& page) {
  server_->sendHeader("Cache-Control", "no-store");
  server_->sendHeader("X-Content-Type-Options", "nosniff");
  server_->sendHeader("X-Frame-Options", "DENY");
  server_->sendHeader("Referrer-Policy", "no-referrer");
  server_->sendHeader(
      "Content-Security-Policy",
      "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; base-uri 'none'");
  server_->send(status, "text/html; charset=utf-8", page);
}

void ProvisioningPortal::sendRedirect(const String& location) {
  server_->sendHeader("Cache-Control", "no-store");
  server_->sendHeader("Location", location);
  server_->send(302, "text/plain", "redirect");
}

void ProvisioningPortal::handleRoot() {
  sendRedirect("/manage");
}

void ProvisioningPortal::handleManage() {
  if (!authorized()) {
    sendHtml(200, renderLogin("", 200));
    return;
  }
  sendHtml(200, renderManage("", 200));
}

void ProvisioningPortal::handleLogin() {
  const uint32_t nowMs = millis();
  if (static_cast<int32_t>(nowMs - lockedUntilMs_) < 0) {
    const uint32_t waitSeconds = (lockedUntilMs_ - nowMs + 999) / 1000;
    sendHtml(429,
             renderLogin(
                 String("登录失败次数过多，请 ") + waitSeconds + " 秒后重试",
                 429));
    return;
  }
  const String supplied = server_->arg("password");
  if (!constantTimeEqual(supplied, POWER_NODE_ADMIN_PASSWORD)) {
    failedLogins_ += 1;
    if (failedLogins_ >= kMaxFailedLogins) {
      failedLogins_ = 0;
      lockedUntilMs_ = nowMs + kLoginLockoutMs;
      sendHtml(429,
               renderLogin("连续登录失败，管理页已锁定 60 秒", 429));
      return;
    }
    sendHtml(401, renderLogin("管理员密码不正确", 401));
    return;
  }
  failedLogins_ = 0;
  lockedUntilMs_ = 0;
  adminSession_ = randomSessionToken();
  refreshSession();
  setSessionCookie(adminSession_, kAdminSessionTimeoutMs / 1000);
  sendRedirect("/manage");
}

void ProvisioningPortal::handleLogout() {
  adminSession_ = "";
  sessionExpiresAtMs_ = 0;
  clearSessionCookie();
  sendRedirect("/manage");
}

void ProvisioningPortal::handleManageStatus() {
  if (!authorized()) {
    server_->send(401,
                  "application/json",
                  "{\"ok\":false,\"error\":\"unauthorized\"}");
    return;
  }
  if (existing_ == nullptr || relays_ == nullptr) {
    server_->send(500,
                  "application/json",
                  "{\"ok\":false,\"error\":\"state unavailable\"}");
    return;
  }
  JsonDocument document;
  document["ok"] = true;
  document["firmware"] = kFirmwareVersion;
  document["enrolled"] = existing_->isEnrolled();
  document["has_wifi"] = existing_->hasWifi();
  document["node_name"] = existing_->nodeName;
  document["node_id"] = existing_->isEnrolled() ? existing_->nodeId : "";
  document["server_url"] = existing_->serverUrl.isEmpty()
                               ? String(kDefaultServerUrl)
                               : existing_->serverUrl;
  document["wifi_ssid"] = existing_->wifiSsid;
  document["ip"] =
      portalActive_ ? WiFi.softAPIP().toString() : WiFi.localIP().toString();
  document["mac"] = WiFi.macAddress();
  document["rssi"] = portalActive_ ? 0 : WiFi.RSSI();
  document["portal_active"] = portalActive_;
  document["uptime_ms"] = uptimeMs();
  JsonArray cidrs = document["allow_cidrs"].to<JsonArray>();
  for (const String& cidr : existing_->allowCidrs) {
    cidrs.add(cidr);
  }
  JsonArray channels = document["channels"].to<JsonArray>();
  for (const ChannelSnapshot& channel : relays_->snapshot()) {
    JsonObject item = channels.add<JsonObject>();
    item["channel"] = channel.channel;
    item["gpio"] = channel.gpio;
    item["name"] = channel.name;
    item["level"] = channel.level;
    item["idle_level"] = channel.idleLevel;
    item["active_level"] = channel.activeLevel;
    item["busy"] = channel.busy;
    item["pulses"] = channel.pulses;
    item["fault"] = channel.fault;
  }
  String payload;
  serializeJson(document, payload);
  server_->sendHeader("Cache-Control", "no-store");
  server_->send(200, "application/json", payload);
}

void ProvisioningPortal::handleWifiScan() {
  if (!authorized()) {
    server_->sendHeader("Cache-Control", "no-store");
    server_->sendHeader("X-Content-Type-Options", "nosniff");
    server_->send(
        401,
        "application/json",
        "{\"ok\":false,\"error\":\"unauthorized\"}");
    return;
  }

  esp_task_wdt_reset();
  WiFi.scanDelete();
  const int16_t scanCount =
      WiFi.scanNetworks(false, false, false, kWifiScanMaxMsPerChannel);
  esp_task_wdt_reset();

  std::vector<ScannedWifi> networks;
  if (scanCount > 0) {
    const int16_t usableCount = scanCount > 255 ? 255 : scanCount;
    networks.reserve(static_cast<size_t>(usableCount));
    for (int16_t i = 0; i < usableCount; ++i) {
      const uint8_t index = static_cast<uint8_t>(i);
      const String ssid = WiFi.SSID(index);
      if (ssid.isEmpty()) {
        continue;
      }
      const int32_t rssi = WiFi.RSSI(index);
      const uint8_t channel =
          static_cast<uint8_t>(WiFi.channel(index));
      const wifi_auth_mode_t auth = WiFi.encryptionType(index);
      bool merged = false;
      for (ScannedWifi& existing : networks) {
        if (existing.ssid == ssid) {
          if (rssi > existing.rssi) {
            existing.rssi = rssi;
            existing.channel = channel;
            existing.auth = auth;
          }
          merged = true;
          break;
        }
      }
      if (!merged) {
        ScannedWifi item;
        item.ssid = ssid;
        item.rssi = rssi;
        item.channel = channel;
        item.auth = auth;
        networks.push_back(item);
      }
    }
  }
  WiFi.scanDelete();

  std::sort(networks.begin(),
            networks.end(),
            [](const ScannedWifi& left, const ScannedWifi& right) {
              return left.rssi > right.rssi;
            });
  const bool truncated = networks.size() > kMaxWifiScanResults;
  if (truncated) {
    networks.resize(kMaxWifiScanResults);
  }

  JsonDocument document;
  document["ok"] = true;
  document["truncated"] = truncated;
  JsonArray results = document["networks"].to<JsonArray>();
  for (const ScannedWifi& network : networks) {
    JsonObject item = results.add<JsonObject>();
    item["ssid"] = network.ssid;
    item["rssi"] = network.rssi;
    item["channel"] = network.channel;
    item["secure"] = network.auth != WIFI_AUTH_OPEN;
    item["auth"] = wifiAuthLabel(network.auth);
  }
  String payload;
  serializeJson(document, payload);
  server_->sendHeader("Cache-Control", "no-store");
  server_->sendHeader("X-Content-Type-Options", "nosniff");
  server_->send(200, "application/json", payload);
}

bool ProvisioningPortal::parseCidrs(const String& input,
                                    std::vector<String>& cidrs,
                                    String& error) const {
  cidrs.clear();
  String token;
  auto consume = [&]() -> bool {
    if (token.isEmpty()) {
      return true;
    }
    uint32_t network = 0;
    uint8_t prefix = 0;
    if (!parseIpv4Cidr(token, network, prefix)) {
      error = String("invalid IPv4 CIDR: ") + token;
      return false;
    }
    for (const String& existing : cidrs) {
      if (existing == token) {
        token = "";
        return true;
      }
    }
    if (cidrs.size() >= 16) {
      error = "at most 16 allow_cidrs entries are supported";
      return false;
    }
    cidrs.push_back(token);
    token = "";
    return true;
  };
  for (size_t i = 0; i < input.length(); ++i) {
    const char ch = input[i];
    if (ch == ',' || ch == ';' || ch == ' ' || ch == '\t' || ch == '\n' ||
        ch == '\r') {
      if (!consume()) {
        return false;
      }
    } else {
      token += ch;
    }
  }
  return consume();
}

void ProvisioningPortal::handleManageConfig() {
  if (!authorized()) {
    sendHtml(401, renderLogin("管理会话已过期，请重新登录", 401));
    return;
  }
  if (server_ == nullptr || existing_ == nullptr) {
    return;
  }

  const String ssid = server_->arg("wifi_ssid");
  const String wifiPassword = server_->arg("wifi_password");
  String error;

  if (existing_->isEnrolled()) {
    if (ssid.isEmpty() || ssid.length() > 32) {
      sendHtml(422, renderManage("Wi-Fi SSID 必须为 1～32 字节", 422));
      return;
    }
    CandidateWifi candidate;
    candidate.ssid = ssid;
    candidate.password = wifiPassword;
    if (existing_->hasWifi()) {
      if (!saveCandidateWifi(candidate, error)) {
        sendHtml(422, renderManage(error, 422));
        return;
      }
      scheduleRestart(1500);
      sendHtml(
          200,
          renderResult(
              "候选 Wi-Fi 已保存",
              "设备将重启并尝试连接新 Wi-Fi。原配置仍保留在 NVS；若连接失败会自动回退原 Wi-Fi，不会清除节点身份或 Token。"));
      return;
    }
    existing_->wifiSsid = ssid;
    existing_->wifiPassword = wifiPassword;
    if (!validateNodeConfig(*existing_, error) ||
        !saveNodeConfig(*existing_, error)) {
      existing_->wifiSsid = "";
      existing_->wifiPassword = "";
      sendHtml(422, renderManage(error, 422));
      return;
    }
    clearCandidateWifi();
    scheduleRestart(1500);
    sendHtml(200,
             renderResult("Wi-Fi 已保存",
                          "设备将重启并连接已配置的 Wi-Fi。"));
    return;
  }

  const String serverUrl = normalizeServerUrl(server_->arg("server_url"));
  const String enrollmentTokenId = server_->arg("enrollment_token_id");
  const String enrollmentToken = server_->arg("enrollment_token");
  const String nodeName = server_->arg("name");
  const String cidrsText = server_->arg("allow_cidrs");
  const String channelsText = server_->arg("channels_json");

  NodeConfig candidate;
  candidate.provisioned = true;
  candidate.wifiSsid = ssid;
  candidate.wifiPassword = wifiPassword;
  candidate.serverUrl = serverUrl;
  candidate.enrollmentTokenId = enrollmentTokenId;
  candidate.enrollmentToken = enrollmentToken;
  candidate.nodeName = nodeName;

  lastSsid_ = ssid;
  lastName_ = nodeName;
  lastServerUrl_ = serverUrl;
  lastEnrollmentTokenId_ = enrollmentTokenId;
  lastCidrs_ = cidrsText;
  lastChannels_ = channelsText;

  if (!parseCidrs(cidrsText, candidate.allowCidrs, error) ||
      !parseChannelsJson(channelsText, candidate.channels, error) ||
      !validateBootstrapConfig(candidate, error)) {
    sendHtml(422, renderManage(error, 422));
    return;
  }
  if (!saveNodeConfig(candidate, error)) {
    sendHtml(500, renderManage(error, 500));
    return;
  }
  *existing_ = candidate;
  scheduleRestart(1500);
  sendHtml(
      200,
      renderResult(
          "首次配网配置已保存",
          "设备将在约 2 秒后重启并连接 Wi-Fi，然后自动同步时间、使用 Enrollment Token 注册到服务端。成功后节点会保存独立 Node Token 与 Force Token，并清除 NVS 中的 Enrollment Token。"));
}

void ProvisioningPortal::handleManageServer() {
  if (!authorized()) {
    sendHtml(401, renderLogin("管理会话已过期，请重新登录", 401));
    return;
  }
  if (existing_ == nullptr) {
    return;
  }
  const String url = normalizeServerUrl(server_->arg("server_url"));
  String error;
  if (!validateServerUrl(url, error)) {
    sendHtml(422, renderManage(error, 422));
    return;
  }
  if (url == existing_->serverUrl) {
    sendRedirect("/manage");
    return;
  }
  const String previous = existing_->serverUrl;
  existing_->serverUrl = url;
  if (!saveNodeConfig(*existing_, error)) {
    existing_->serverUrl = previous;
    sendHtml(500, renderManage(error, 500));
    return;
  }
  scheduleRestart(1200);
  sendHtml(200,
           renderResult("中心服务地址已更新",
                        "设备将在约 1 秒后重启并改用 " + url +
                            " 上报心跳。节点身份和 Token 保持不变。"));
}

void ProvisioningPortal::handleWifiReset() {
  if (!authorized()) {
    sendHtml(401, renderLogin("管理会话已过期，请重新登录", 401));
    return;
  }
  if (existing_ == nullptr) {
    return;
  }
  if (!existing_->isEnrolled()) {
    sendHtml(200,
             renderResult("无需清除 Wi-Fi",
                          "节点尚未注册。请直接在管理页填写新的 Wi-Fi 与注册信息。"));
    return;
  }
  existing_->wifiSsid = "";
  existing_->wifiPassword = "";
  String error;
  if (!saveNodeConfig(*existing_, error)) {
    sendHtml(500, renderManage(error, 500));
    return;
  }
  clearCandidateWifi();
  scheduleRestart(1500);
  sendHtml(
      200,
      renderResult(
          "Wi-Fi 已清除",
          "节点身份和 Token 已保留。设备重启后将进入配网 AP；重新连接 Wi-Fi 后无需再次注册。"));
}

void ProvisioningPortal::handleExitPortal() {
  if (!authorized()) {
    sendHtml(401, renderLogin("管理会话已过期，请重新登录", 401));
    return;
  }
  if (!portalActive_) {
    sendRedirect("/manage");
    return;
  }
  if (!existing_->hasWifi()) {
    sendHtml(
        422, renderManage("没有可恢复的 Wi-Fi 配置，请先完成配网", 422));
    return;
  }
  exitPortalRequested_ = true;
  sendHtml(200,
           renderResult("正在退出配网模式",
                        "设备将关闭配网 AP，并恢复原有 Wi-Fi 连接。"));
}

void ProvisioningPortal::handleNotFound() {
  if (server_ == nullptr) {
    return;
  }
  if (portalActive_ && server_->method() == HTTP_GET &&
      server_->uri() != "/favicon.ico") {
    server_->sendHeader("Cache-Control", "no-store");
    server_->sendHeader("Location", "http://192.168.4.1/manage");
    server_->send(302, "text/plain", "redirect to local management page");
    return;
  }
  server_->sendHeader("Cache-Control", "no-store");
  server_->send(
      404,
      "application/json",
      "{\"ok\":false,\"code\":\"NOT_FOUND\",\"error\":\"endpoint not found\"}");
}

String ProvisioningPortal::renderLogin(const String& error, int status) {
  (void)status;
  String page;
  page.reserve(5000);
  page += F("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
  page += F("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
  page += F("<title>PowerNode 本地管理登录</title><style>");
  page += F("body{font-family:system-ui,-apple-system,'PingFang SC',sans-serif;background:#07111f;color:#e2e8f0;margin:0;padding:24px;display:grid;place-items:center;min-height:100vh;box-sizing:border-box}");
  page += F("main{width:min(440px,100%);background:#0f1d31;border:1px solid #243753;border-radius:18px;padding:26px;box-shadow:0 24px 70px rgba(0,0,0,.38)}");
  page += F("h1{font-size:22px;margin:0 0 8px}.muted{color:#9fb0c8;line-height:1.55;font-size:14px}.badge{display:inline-block;background:#123047;color:#7dd3fc;border-radius:999px;padding:4px 10px;font-size:12px;margin-bottom:12px}");
  page += F("input{width:100%;box-sizing:border-box;margin-top:8px;padding:12px;border-radius:10px;border:1px solid #355071;background:#0a1525;color:#f8fafc;font:inherit}");
  page += F("button{width:100%;margin-top:14px;border:0;border-radius:10px;padding:12px;background:#14b8a6;color:#042f2e;font:inherit;font-weight:800;cursor:pointer}.err{background:#3b1720;border:1px solid #7f1d1d;color:#fecaca;padding:10px;border-radius:9px;margin:12px 0}");
  page += F("code{background:#1e293b;padding:2px 6px;border-radius:5px}</style></head><body><main>");
  page += F("<span class=\"badge\">本地设备管理</span><h1>");
  page += htmlEscape(apSsid_);
  page += F("</h1><p class=\"muted\">连接到设备 AP 并不等于拥有修改权限。请输入设备管理员密码。无线 AP 默认不设密码。</p>");
  if (!error.isEmpty()) {
    page += F("<div class=\"err\">");
    page += htmlEscape(error);
    page += F("</div>");
  }
  page += F("<form method=\"post\" action=\"/manage/login\"><label class=\"muted\">设备管理员密码<input type=\"password\" name=\"password\" required autocomplete=\"current-password\" autofocus></label>");
  page += F("<button type=\"submit\">登录本地管理页</button></form>");
  page += F("<p class=\"muted\">STA 模式可访问 <code>http://");
  page += htmlEscape(mdnsHostname_);
  page += F(".local/manage</code> 或设备 IP；AP 模式访问 <code>http://192.168.4.1/manage</code>。</p>");
  page += F("</main></body></html>");
  return page;
}

String ProvisioningPortal::renderManage(const String& error, int status) {
  (void)status;
  const bool enrolled = existing_ != nullptr && existing_->isEnrolled();
  const bool hasWifi = existing_ != nullptr && existing_->hasWifi();
  String page;
  page.reserve(enrolled ? 14000 : 19000);
  page += F("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
  page += F("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
  page += F("<title>PowerNode 本地管理</title><style>");
  page += F(":root{color-scheme:dark}*{box-sizing:border-box}body{font-family:system-ui,-apple-system,'PingFang SC',sans-serif;background:#07111f;color:#e2e8f0;margin:0;padding:20px}");
  page += F("main{max-width:900px;margin:0 auto}.card{background:#0f1d31;border:1px solid #243753;border-radius:16px;padding:22px;margin-bottom:16px;box-shadow:0 18px 50px rgba(0,0,0,.24)}");
  page += F("h1{font-size:23px;margin:0 0 8px}h2{font-size:17px;margin:0 0 12px}.muted{color:#9fb0c8;line-height:1.6;font-size:14px}.grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px}");
  page += F(".metric{background:#0a1525;border:1px solid #1d324e;border-radius:11px;padding:12px}.label{font-size:11px;color:#8aa0bb;text-transform:uppercase;letter-spacing:.06em}.value{margin-top:5px;font-weight:700;word-break:break-word}");
  page += F("label{display:flex;flex-direction:column;gap:6px;font-size:13px;color:#cbd5e1;font-weight:650}.full{grid-column:1/-1}input,textarea{width:100%;font:inherit;font-weight:400;border-radius:9px;border:1px solid #355071;background:#0a1525;color:#f8fafc;padding:10px 12px}");
  page += F("textarea{font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:12px;line-height:1.5;min-height:240px}button{border:0;border-radius:10px;padding:11px 16px;background:#14b8a6;color:#042f2e;font:inherit;font-weight:800;cursor:pointer}button.secondary{background:#263b58;color:#e2e8f0}button.danger{background:#7f1d1d;color:#fee2e2}button:disabled{opacity:.65;cursor:wait}.actions{display:flex;gap:10px;flex-wrap:wrap;margin-top:14px}.err{background:#3b1720;border:1px solid #7f1d1d;color:#fecaca;padding:11px;border-radius:9px;margin-bottom:12px}.ok{background:#0d2f2c;border:1px solid #115e59;color:#99f6e4;padding:11px;border-radius:9px;margin-bottom:12px}.warn{background:#2f220f;border:1px solid #854d0e;color:#fde68a;padding:12px;border-radius:10px;line-height:1.55;font-size:13px}.pill{display:inline-block;background:#123047;color:#7dd3fc;border-radius:999px;padding:4px 9px;font-size:12px;margin-right:6px}code{font-size:12px;background:#1e293b;padding:2px 5px;border-radius:5px}");
  page += F(".wifi-scan{margin:14px 0 4px;padding:14px;border:1px solid #1d324e;border-radius:12px;background:#0a1525}.wifi-scan-head{display:flex;justify-content:space-between;align-items:flex-start;gap:12px;flex-wrap:wrap}.wifi-scan h3{font-size:15px;margin:0 0 4px}.wifi-scan p{margin:0}.scan-list{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px;margin-top:10px}.scan-item{display:flex;flex-direction:column;align-items:flex-start;gap:4px;text-align:left;background:#10233a;border:1px solid #29415f;color:#e2e8f0;padding:10px 12px;font-weight:600;margin:0}.scan-item:hover,.scan-item:focus{border-color:#14b8a6;background:#123047;outline:none}.scan-item.selected{border-color:#14b8a6;background:#0d2f2c}.scan-ssid{word-break:break-all;font-size:14px}.scan-meta{font-size:11px;color:#9fb0c8;font-weight:400}.scan-status{margin-top:10px;min-height:22px}@media(max-width:680px){.grid,.scan-list{grid-template-columns:1fr}}");
  page += F("</style></head><body><main><div class=\"card\"><h1>");
  page += htmlEscape(apSsid_);
  page += F(" 本地管理</h1><p class=\"muted\"><span class=\"pill\">固件 ");
  page += htmlEscape(kFirmwareVersion);
  page += F("</span><span class=\"pill\">");
  page += portalActive_ ? "配网 AP 活动" : "局域网 STA 模式";
  page += F("</span>访问地址：<code>http://");
  page += htmlEscape(mdnsHostname_);
  page += F(".local/manage</code> 或 <code>http://192.168.4.1/manage</code></p>");

  if (!error.isEmpty()) {
    page += F("<div class=\"err\">");
    page += htmlEscape(error);
    page += F("</div>");
  }
  page += F("<div class=\"grid\"><div class=\"metric\"><div class=\"label\">Wi-Fi</div><div class=\"value\">");
  page += existing_->hasWifi() ? htmlEscape(existing_->wifiSsid)
                               : F("未配置 / 已清除");
  page += F("</div></div><div class=\"metric\"><div class=\"label\">IP 地址</div><div class=\"value\">");
  page += portalActive_ ? WiFi.softAPIP().toString()
                        : WiFi.localIP().toString();
  page += F("</div></div><div class=\"metric\"><div class=\"label\">MAC</div><div class=\"value\">");
  page += WiFi.macAddress();
  page += F("</div></div><div class=\"metric\"><div class=\"label\">信号强度</div><div class=\"value\">");
  page += portalActive_ ? "AP 模式" : String(WiFi.RSSI()) + " dBm";
  page += F("</div></div><div class=\"metric\"><div class=\"label\">节点状态</div><div class=\"value\">");
  page += enrolled ? "已注册" : "等待首次自动注册";
  page += F("</div></div><div class=\"metric\"><div class=\"label\">服务端</div><div class=\"value\">");
  page += existing_->serverUrl.isEmpty()
              ? F("未设置")
              : htmlEscape(existing_->serverUrl);
  page += F("</div></div></div>");
  if (enrolled) {
    page += F("<p class=\"muted\">节点 ID：<code>");
    page += htmlEscape(existing_->nodeId);
    page += F("</code>。节点 Token 和 Force Token 已加密/隐藏保存在 NVS，本页面永不显示或回传。</p>");
  }
  page += F("</div>");

  page += F("<div class=\"card\"><h2>");
  page += enrolled ? "修改 Wi-Fi" : "首次配网与自动注册";
  page += F("</h2>");
  page += F("<div class=\"warn\"><strong>接线安全：</strong>ESP32-C3 GPIO 仅支持 3.3V 逻辑且不耐 5V。禁止给 GPIO 输入 5V，禁止用 GPIO 直接驱动 5V 线圈。继电器必须是光耦隔离、无源干接点 COM/NO/NC；禁止向电脑电源键或主板 F_PANEL 注入电压，禁止与主板强制共地。仅在继电器模块明确支持 3.3V 触发时直连，否则必须增加 NPN/MOS 驱动并在通道 JSON 中标记。</div>");
  page += F("<div class=\"wifi-scan\"><div class=\"wifi-scan-head\"><div><h3>扫描附近 Wi-Fi</h3><p class=\"muted\">ESP32-C3 仅支持 2.4GHz；点击任意 SSID 会自动填入下面的表单，密码仍需手动输入。</p></div><button type=\"button\" id=\"wifi-scan-btn\" class=\"secondary\">扫描附近 2.4GHz Wi-Fi</button></div><div id=\"wifi-scan-status\" class=\"muted scan-status\" aria-live=\"polite\"></div><div id=\"wifi-scan-list\" class=\"scan-list\"></div></div>");

  if (enrolled) {
    page += F("<p class=\"muted\">");
    if (hasWifi) {
      page += F("保存时会先把新 SSID/密码写入独立的候选 Wi-Fi NVS，不覆盖当前唯一配置。设备重启后先尝试新 Wi-Fi；连接失败会自动回退旧配置，连接成功后才提升为正式配置。");
    } else {
      page += F("当前没有可用 Wi-Fi。请填写新的 2.4GHz Wi-Fi，设备保存后重启并自动恢复在线。");
    }
    page += F("</p><form method=\"post\" action=\"/manage/config\"><div class=\"grid\">");
    page += F("<label>Wi-Fi SSID<input name=\"wifi_ssid\" required maxlength=\"32\" value=\"");
    page += htmlEscape(existing_->wifiSsid);
    page += F("\"></label><label>Wi-Fi 密码（开放网络可留空，保存后不回显）<input name=\"wifi_password\" type=\"password\" maxlength=\"64\" autocomplete=\"new-password\"></label>");
    page += F("</div><div class=\"actions\"><button type=\"submit\">保存候选 Wi-Fi 并重启</button></div></form>");
    page += F("<form method=\"post\" action=\"/manage/server\"><div class=\"grid\"><label class=\"full\">中心服务地址（保存后重启生效；建议直接填管理端 IP，例如 http://192.168.1.10）<input name=\"server_url\" required maxlength=\"200\" placeholder=\"http://192.168.1.10\" value=\"");
    page += htmlEscape(existing_->serverUrl);
    page += F("\"></label></div><div class=\"actions\"><button type=\"submit\">保存服务地址并重启</button></div></form><p class=\"muted\">填写 <code>.local</code> 名称依赖当前网络的 mDNS 转发；部分路由器不会转发，节点会解析失败并离线。填管理端 IP 更稳妥。</p>");
    page += F("<form method=\"post\" action=\"/manage/wifi-reset\" onsubmit=\"return confirm('清除 Wi-Fi 并进入配网 AP？节点身份与 Token 会保留。')\"><div class=\"actions\"><button class=\"secondary\" type=\"submit\">清除 Wi-Fi（保留节点身份）</button></div></form>");
    page += F("<p class=\"muted\">通道配置（只读）：</p><textarea readonly spellcheck=\"false\">");
    page += htmlEscape(channelsToJson(existing_->channels, true));
    page += F("</textarea>");
  } else {
    page += F("<p class=\"muted\">首次配网只需填写 Wi-Fi 和一次性 Enrollment Token。节点联网后通过 <code>/api/v1/nodes/enroll</code> 自动注册；管理端按 MAC 幂等创建节点，返回本节点独立的 Node Token 与 Force Token。成功后固件会清除 Enrollment Token，不需要在管理端手工抄写 Token。</p>");
    page += F("<form method=\"post\" action=\"/manage/config\"><div class=\"grid\">");
    page += F("<label class=\"full\">Wi-Fi SSID（仅支持 2.4GHz）<input name=\"wifi_ssid\" required maxlength=\"32\" autocomplete=\"off\" value=\"");
    page += htmlEscape(lastSsid_);
    page += F("\"></label><label class=\"full\">Wi-Fi 密码（开放网络可留空；WPA 至少 8 位，不落日志、不回显）<input name=\"wifi_password\" type=\"password\" maxlength=\"64\" autocomplete=\"new-password\"></label>");
    page += F("<label class=\"full\">中心服务地址（仅 HTTP origin，不带路径；建议直接填管理端 IP）<input name=\"server_url\" required maxlength=\"200\" placeholder=\"http://192.168.1.10\" value=\"");
    page += htmlEscape(lastServerUrl_.isEmpty()
                           ? String(kDefaultServerUrl)
                           : lastServerUrl_);
    page += F("\"></label><label>Enrollment Token ID<input name=\"enrollment_token_id\" required maxlength=\"64\" autocomplete=\"off\" value=\"");
    page += htmlEscape(lastEnrollmentTokenId_);
    page += F("\"></label><label>节点名称<input name=\"name\" required maxlength=\"100\" value=\"");
    page += htmlEscape(lastName_);
    page += F("\"></label><label class=\"full\">一次性 Enrollment Token（16～128 位，仅本次提交使用，不回显）<input name=\"enrollment_token\" type=\"password\" required minlength=\"16\" maxlength=\"128\" autocomplete=\"new-password\"></label>");
    page += F("<label class=\"full\">允许来源 IPv4 CIDR（逗号分隔；强烈建议填写局域网网段，留空表示不限制）<input name=\"allow_cidrs\" maxlength=\"512\" placeholder=\"192.168.1.0/24\" value=\"");
    page += htmlEscape(lastCidrs_);
    page += F("\"></label><label class=\"full\">继电器通道 JSON（最多 16 路；GPIO9、11～19 禁用；不支持 3.3V 触发时必须设置 external_driver=true）<textarea name=\"channels_json\" required spellcheck=\"false\">");
    page += htmlEscape(lastChannels_);
    page += F("</textarea></label></div><div class=\"actions\"><button type=\"submit\">保存配置并重启</button></div></form>");
  }
  page += F("</div>");

  if (portalActive_ && hasWifi) {
    page += F("<div class=\"card\"><h2>恢复原网络</h2><p class=\"muted\">本次配网 AP 是临时开启，不会清除原配置。可以等待超时自动退出，或立即恢复原 Wi-Fi。</p><form method=\"post\" action=\"/manage/portal/exit\"><button class=\"secondary\" type=\"submit\">退出配网 AP 并恢复 Wi-Fi</button></form></div>");
  }
  page += F("<div class=\"card\"><h2>恢复与会话</h2><p class=\"muted\">GPIO9 短按 50ms～2s：临时开启配网 AP，不清除配置；长按 5s：释放全部继电器、清除 NVS 并重启。串口 CLI（115200）支持 <code>help</code>、<code>status</code>、<code>server [url]</code>、<code>portal</code>、<code>reconnect</code>、<code>wifi-reset</code>、<code>factory-reset</code>，且不会输出任何密码或 Token。</p><form method=\"post\" action=\"/manage/logout\"><button class=\"secondary\" type=\"submit\">退出管理员会话</button></form></div>");
  page += F(R"HTML(<script>
(function () {
  var button = document.getElementById('wifi-scan-btn');
  var status = document.getElementById('wifi-scan-status');
  var list = document.getElementById('wifi-scan-list');
  var ssidInput = document.querySelector('input[name="wifi_ssid"]');
  var passwordInput = document.querySelector('input[name="wifi_password"]');
  if (!button || !status || !list) return;

  function setStatus(text) {
    status.textContent = text;
  }

  function clearSelection() {
    var items = list.querySelectorAll('.scan-item');
    for (var i = 0; i < items.length; i++) {
      items[i].classList.remove('selected');
      items[i].setAttribute('aria-pressed', 'false');
    }
  }

  function selectNetwork(item, network) {
    if (!ssidInput) return;
    ssidInput.value = network.ssid;
    ssidInput.dispatchEvent(new Event('input', { bubbles: true }));
    if (passwordInput) passwordInput.focus();
    clearSelection();
    item.classList.add('selected');
    item.setAttribute('aria-pressed', 'true');
    setStatus(network.secure
      ? '已填入 SSID：' + network.ssid + '，请输入密码后保存。'
      : '已填入 SSID：' + network.ssid + '（开放网络，密码可留空）。');
  }

  function renderNetworks(networks, truncated) {
    list.textContent = '';
    if (!networks.length) {
      setStatus('未发现 2.4GHz Wi-Fi，可重试或手动输入 SSID。');
      return;
    }
    setStatus('发现 ' + networks.length + ' 个 2.4GHz 网络，点击 SSID 自动填入' +
      (truncated ? '（仅显示信号最强的 ' + networks.length + ' 个）' : '') + '。');
    networks.forEach(function (network) {
      var item = document.createElement('button');
      item.type = 'button';
      item.className = 'scan-item';
      item.setAttribute('aria-pressed', 'false');
      var ssid = document.createElement('span');
      ssid.className = 'scan-ssid';
      ssid.textContent = network.ssid;
      var meta = document.createElement('span');
      meta.className = 'scan-meta';
      meta.textContent = network.rssi + ' dBm · CH ' + network.channel + ' · ' +
        (network.secure ? (network.auth || '加密') : '开放');
      item.appendChild(ssid);
      item.appendChild(meta);
      item.addEventListener('click', function () {
        selectNetwork(item, network);
      });
      list.appendChild(item);
    });
    if (ssidInput && ssidInput.value) {
      var items = list.querySelectorAll('.scan-item');
      for (var i = 0; i < items.length; i++) {
        if (items[i].querySelector('.scan-ssid').textContent === ssidInput.value) {
          items[i].classList.add('selected');
          items[i].setAttribute('aria-pressed', 'true');
          break;
        }
      }
    }
  }

  function finishScan(label) {
    button.disabled = false;
    button.textContent = label;
  }

  button.addEventListener('click', function () {
    button.disabled = true;
    button.textContent = '扫描中…（约 2 秒）';
    list.textContent = '';
    setStatus('正在扫描附近 2.4GHz Wi-Fi，请保持设备连接不断开…');
    fetch('/manage/wifi-scan', { cache: 'no-store' })
      .then(function (response) {
        if (response.status === 401) {
          setStatus('管理会话已过期，请刷新页面后重新登录。');
          return null;
        }
        return response.json().then(function (data) {
          if (!response.ok || !data.ok) {
            throw new Error(data && data.error ? data.error : '扫描失败');
          }
          return data;
        });
      })
      .then(function (data) {
        if (data) renderNetworks(data.networks || [], !!data.truncated);
        finishScan('重新扫描 2.4GHz Wi-Fi');
      })
      .catch(function (error) {
        setStatus('扫描失败：' + (error && error.message ? error.message : '请稍后重试'));
        finishScan('重新扫描 2.4GHz Wi-Fi');
      });
  });
})();
</script>)HTML");
  page += F("</main></body></html>");
  return page;
}

String ProvisioningPortal::renderResult(const String& title,
                                        const String& message) {
  String page;
  page.reserve(4500);
  page += F("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>");
  page += htmlEscape(title);
  page += F("</title><style>body{font-family:system-ui,-apple-system,'PingFang SC',sans-serif;background:#07111f;color:#e2e8f0;padding:24px}main{max-width:650px;margin:auto;background:#0f1d31;border:1px solid #243753;border-radius:16px;padding:24px}h1{color:#5eead4}p{line-height:1.7;color:#b6c4d8}a{color:#7dd3fc}</style></head><body><main><h1>");
  page += htmlEscape(title);
  page += F("</h1><p>");
  page += htmlEscape(message);
  page += F("</p><p><a href=\"/manage\">返回本地管理页</a></p></main></body></html>");
  return page;
}

}  // namespace powernode
