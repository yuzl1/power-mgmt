#include "node_config.h"

#include "net_utils.h"

#include <ArduinoJson.h>

namespace powernode {

namespace {

bool hasWhitespaceOrControl(const String& value) {
  for (size_t i = 0; i < value.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(value[i]);
    if (ch <= 0x20 || ch == 0x7f) {
      return true;
    }
  }
  return false;
}

bool isNodeIdChar(char raw) {
  const unsigned char ch = static_cast<unsigned char>(raw);
  return (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
         (ch >= '0' && ch <= '9') || ch == '-' || ch == '_' || ch == '.' ||
         ch == ':';
}

bool isTokenChar(char raw) {
  const unsigned char ch = static_cast<unsigned char>(raw);
  return ch > 0x20 && ch < 0x7f;
}

String readStringField(JsonVariantConst value) {
  if (!value.is<const char*>()) {
    return String();
  }
  return String(value.as<const char*>());
}

bool parseStringField(JsonObjectConst object,
                      const char* key,
                      String& output,
                      bool required,
                      String& error) {
  JsonVariantConst value = object[key];
  if (value.isNull()) {
    if (required) {
      error = String("missing field: ") + key;
      return false;
    }
    output = "";
    return true;
  }
  if (!value.is<const char*>()) {
    error = String("field must be a string: ") + key;
    return false;
  }
  output = String(value.as<const char*>());
  return true;
}

bool readIntegerField(JsonObjectConst object,
                      const char* key,
                      long& output,
                      String& error) {
  JsonVariantConst value = object[key];
  if (!value.is<long>()) {
    error = String("field must be an integer: ") + key;
    return false;
  }
  output = value.as<long>();
  return true;
}

}  // namespace

std::vector<ChannelConfig> defaultChannels() {
  ChannelConfig channel;
  channel.channel = 0;
  channel.gpio = 4;
  channel.name = "POWER SW";
  channel.idleLevel = 1;
  channel.activeLevel = 0;
  channel.pulseMs = 150;
  channel.maxPulseMs = kMaxShortPulseMs;
  return {channel};
}

bool isValidAccessibleGpio(int gpio) {
  if (gpio < 0 || gpio > 21) {
    return false;
  }
  if (gpio == kBootButtonGpio) {
    return false;
  }
  if (gpio >= 11 && gpio <= 17) {
    return false;
  }
  if (gpio >= 18 && gpio <= 19) {
    return false;
  }
  return true;
}

std::vector<GpioCapability> gpioCapabilities() {
  std::vector<GpioCapability> capabilities;
  for (int gpio : {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 20, 21}) {
    GpioCapability capability;
    capability.gpio = gpio;
    capability.usable = isValidAccessibleGpio(gpio);
    capability.reserved = !capability.usable;
    switch (gpio) {
      case 0:
      case 1:
        capability.note = "启动/串口复用引脚，接继电器后串口日志可能不可用";
        break;
      case 2:
        capability.note = "启动 strapping 引脚，上电电平影响启动模式，谨慎使用";
        break;
      case 8:
        capability.note = "板载 LED 引脚，通道占用时无法再驱动 LED";
        break;
      case 9:
        capability.note = "BOOT 键 / 临时配网 / 长按恢复，禁止接继电器";
        break;
      case 20:
        capability.note = "UART0 RX，占用后串口不可用";
        break;
      case 21:
        capability.note = "UART0 TX，占用后串口不可用";
        break;
      default:
        capability.note = "3.3V 逻辑 GPIO，禁止输入 5V";
        break;
    }
    capabilities.push_back(capability);
  }
  return capabilities;
}

String normalizeServerUrl(const String& url) {
  String value = url;
  value.trim();
  while (value.endsWith("/")) {
    value.remove(value.length() - 1);
  }
  return value;
}

bool validateServerUrl(const String& url, String& error) {
  const String value = normalizeServerUrl(url);
  if (value.isEmpty() || value.length() > 200) {
    error = "server URL must contain 1 to 200 characters";
    return false;
  }
  if (!value.startsWith("http://")) {
    error = "server URL must start with http:// in this firmware build";
    return false;
  }
  const int hostStart = 7;
  int pathStart = value.indexOf('/', hostStart);
  const String authority =
      pathStart < 0 ? value.substring(hostStart)
                    : value.substring(hostStart, pathStart);
  if (authority.isEmpty()) {
    error = "server URL must include a host";
    return false;
  }
  if (value.indexOf('?') >= 0 || value.indexOf('#') >= 0) {
    error = "server URL must not include a query string or fragment";
    return false;
  }
  if (pathStart >= 0 && pathStart != static_cast<int>(value.length()) - 1 &&
      value.indexOf('/', pathStart + 1) >= 0) {
    error = "server URL must be an origin without a path prefix";
    return false;
  }
  for (size_t i = 0; i < value.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(value[i]);
    if (ch <= 0x20 || ch == 0x7f) {
      error = "server URL must not contain whitespace or control characters";
      return false;
    }
  }
  return true;
}

namespace {

bool validateBaseConfig(const NodeConfig& config,
                        String& error,
                        bool requireWifi) {
  error = "";
  if ((requireWifi && config.wifiSsid.isEmpty()) ||
      config.wifiSsid.length() > 32) {
    error = "Wi-Fi SSID must contain 1 to 32 bytes";
    return false;
  }
  for (size_t i = 0; i < config.wifiSsid.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(config.wifiSsid[i]);
    if (ch < 0x20 || ch == 0x7f) {
      error = "Wi-Fi SSID contains control characters";
      return false;
    }
  }
  if (!config.wifiPassword.isEmpty() &&
      (config.wifiPassword.length() < 8 || config.wifiPassword.length() > 64)) {
    error = "Wi-Fi password must be empty or contain 8 to 64 characters";
    return false;
  }
  for (size_t i = 0; i < config.wifiPassword.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(config.wifiPassword[i]);
    if (ch < 0x20 || ch == 0x7f) {
      error = "Wi-Fi password contains control characters";
      return false;
    }
  }
  if (config.allowCidrs.size() > 16) {
    error = "at most 16 allow_cidrs entries are supported";
    return false;
  }
  for (const String& cidr : config.allowCidrs) {
    uint32_t network = 0;
    uint8_t prefix = 0;
    if (cidr.length() > 32 || !parseIpv4Cidr(cidr, network, prefix)) {
      error = String("invalid IPv4 CIDR: ") + cidr;
      return false;
    }
  }
  return validateChannelList(config.channels, error);
}

}  // namespace

bool validateChannelList(const std::vector<ChannelConfig>& channels,
                         String& error) {
  error = "";
  if (channels.empty() || channels.size() > kMaxChannels) {
    error = "between 1 and 16 relay channels are required";
    return false;
  }

  bool channelUsed[kMaxChannels] = {};
  bool gpioUsed[22] = {};
  for (const ChannelConfig& channel : channels) {
    if (channel.channel >= kMaxChannels) {
      error = "channel number must be between 0 and 15";
      return false;
    }
    if (channelUsed[channel.channel]) {
      error = String("duplicate channel ") + channel.channel;
      return false;
    }
    channelUsed[channel.channel] = true;

    if (!isValidAccessibleGpio(channel.gpio)) {
      if (channel.gpio == kBootButtonGpio) {
        error = "GPIO9 is reserved for BOOT/provisioning reset";
      } else if (channel.gpio >= 11 && channel.gpio <= 17) {
        error = "GPIO11-17 are reserved for ESP32-C3 internal flash";
      } else if (channel.gpio >= 18 && channel.gpio <= 19) {
        error = "GPIO18-19 are reserved for USB serial/JTAG";
      } else {
        error = "GPIO must be between 0 and 21";
      }
      return false;
    }
    if (gpioUsed[channel.gpio]) {
      error = String("GPIO") + channel.gpio + " is assigned more than once";
      return false;
    }
    gpioUsed[channel.gpio] = true;

    if (channel.idleLevel > 1 || channel.activeLevel > 1 ||
        channel.idleLevel == channel.activeLevel) {
      error = "idle_level and active_level must be 0 or 1 and must differ";
      return false;
    }
    if (channel.pulseMs < kMinPulseMs || channel.pulseMs > kMaxShortPulseMs) {
      error = "pulse_ms must be between 10 and 1000";
      return false;
    }
    if (channel.maxPulseMs < 50 || channel.maxPulseMs > kMaxShortPulseMs) {
      error = "max_pulse_ms must be between 50 and 1000";
      return false;
    }
    if (channel.pulseMs > channel.maxPulseMs) {
      error = "pulse_ms must not exceed max_pulse_ms";
      return false;
    }
    if (!channel.trigger3v3Supported && !channel.externalDriver) {
      error = String("channel ") + channel.channel +
              ": relay module does not support 3.3V trigger; add an NPN/MOS "
              "driver and set external_driver=true";
      return false;
    }
    if (channel.name.length() > 64) {
      error = "channel name must not exceed 64 bytes";
      return false;
    }
  }
  return true;
}

bool validateBootstrapConfig(const NodeConfig& config, String& error) {
  if (!validateBaseConfig(config, error, true)) {
    return false;
  }
  if (!validateServerUrl(config.serverUrl, error)) {
    return false;
  }
  if (config.enrollmentTokenId.isEmpty() ||
      config.enrollmentTokenId.length() > 64 ||
      hasWhitespaceOrControl(config.enrollmentTokenId)) {
    error = "enrollment token id must contain 1 to 64 non-whitespace characters";
    return false;
  }
  if (config.enrollmentToken.length() < 16 ||
      config.enrollmentToken.length() > 128 ||
      hasWhitespaceOrControl(config.enrollmentToken)) {
    error = "enrollment token must contain 16 to 128 non-whitespace characters";
    return false;
  }
  if (config.nodeName.isEmpty() || config.nodeName.length() > 100) {
    error = "node name must contain 1 to 100 bytes";
    return false;
  }
  return true;
}

bool validateNodeConfig(const NodeConfig& config, String& error) {
  if (!validateBaseConfig(config, error, false)) {
    return false;
  }
  if (!config.serverUrl.isEmpty() &&
      !validateServerUrl(config.serverUrl, error)) {
    return false;
  }
  if (config.nodeId.isEmpty() || config.nodeId.length() > 64) {
    error = "node_id must contain 1 to 64 characters";
    return false;
  }
  for (size_t i = 0; i < config.nodeId.length(); ++i) {
    if (!isNodeIdChar(config.nodeId[i])) {
      error = "node_id may contain only letters, digits, '.', '_', '-', ':'";
      return false;
    }
  }
  if (config.nodeName.isEmpty() || config.nodeName.length() > 100) {
    error = "node name must contain 1 to 100 bytes";
    return false;
  }
  if (config.token.length() < 16 || config.token.length() > 128 ||
      hasWhitespaceOrControl(config.token)) {
    error = "token must contain 16 to 128 non-whitespace ASCII characters";
    return false;
  }
  if (config.forceToken.length() < 16 || config.forceToken.length() > 128 ||
      hasWhitespaceOrControl(config.forceToken)) {
    error = "force token must contain 16 to 128 non-whitespace ASCII characters";
    return false;
  }
  for (size_t i = 0; i < config.token.length(); ++i) {
    if (!isTokenChar(config.token[i])) {
      error = "token must use printable ASCII characters";
      return false;
    }
  }
  for (size_t i = 0; i < config.forceToken.length(); ++i) {
    if (!isTokenChar(config.forceToken[i])) {
      error = "force token must use printable ASCII characters";
      return false;
    }
  }
  if (config.token == config.forceToken) {
    error = "token and force token must be different";
    return false;
  }
  return true;
}

bool parseChannelsJson(const String& input,
                       std::vector<ChannelConfig>& channels,
                       String& error,
                       bool allowEmpty) {
  error = "";
  channels.clear();
  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, input);
  if (parseError) {
    error = String("invalid channels JSON: ") + parseError.c_str();
    return false;
  }
  if (!document.is<JsonArray>()) {
    error = "channels must be a JSON array";
    return false;
  }
  JsonArray array = document.as<JsonArray>();
  if (array.size() == 0) {
    if (!allowEmpty) {
      error = "at least one channel is required";
    }
    return allowEmpty;
  }
  if (array.size() > kMaxChannels) {
    error = "at most 16 channels are supported";
    return false;
  }

  size_t index = 0;
  for (JsonVariant itemValue : array) {
    ++index;
    if (!itemValue.is<JsonObject>()) {
      error = "channel entry " + String(index) + " must be an object";
      return false;
    }
    JsonObject object = itemValue.as<JsonObject>();
    long channel = -1;
    long gpio = -1;
    long idleLevel = 1;
    long activeLevel = 0;
    long pulseMs = 150;
    long maxPulseMs = kMaxShortPulseMs;
    if (!readIntegerField(object, "channel", channel, error) ||
        !readIntegerField(object, "idle_level", idleLevel, error) ||
        !readIntegerField(object, "active_level", activeLevel, error) ||
        !readIntegerField(object, "pulse_ms", pulseMs, error) ||
        !readIntegerField(object, "max_pulse_ms", maxPulseMs, error)) {
      error = "channel entry " + String(index) + ": " + error;
      return false;
    }
    if (!object["gpio"].is<long>()) {
      error = "channel entry " + String(index) + ": field must be an integer: gpio";
      return false;
    }
    gpio = object["gpio"].as<long>();

    if (channel < 0 || channel >= static_cast<long>(kMaxChannels)) {
      error = "channel entry " + String(index) + ": channel must be 0..15";
      return false;
    }
    if (gpio < 0 || gpio > 21 || idleLevel < 0 || idleLevel > 1 ||
        activeLevel < 0 || activeLevel > 1 || pulseMs < 0 || maxPulseMs < 0) {
      error = "channel entry " + String(index) + " contains an out-of-range value";
      return false;
    }

    ChannelConfig parsed;
    parsed.channel = static_cast<uint16_t>(channel);
    parsed.gpio = static_cast<int>(gpio);
    parsed.idleLevel = static_cast<uint8_t>(idleLevel);
    parsed.activeLevel = static_cast<uint8_t>(activeLevel);
    parsed.pulseMs = static_cast<uint32_t>(pulseMs);
    parsed.maxPulseMs = static_cast<uint32_t>(maxPulseMs);
    if (!object["trigger_3v3_supported"].isNull()) {
      if (!object["trigger_3v3_supported"].is<bool>()) {
        error = "channel entry " + String(index) +
                ": trigger_3v3_supported must be a boolean";
        return false;
      }
      parsed.trigger3v3Supported = object["trigger_3v3_supported"].as<bool>();
    }
    if (!object["external_driver"].isNull()) {
      if (!object["external_driver"].is<bool>()) {
        error = "channel entry " + String(index) +
                ": external_driver must be a boolean";
        return false;
      }
      parsed.externalDriver = object["external_driver"].as<bool>();
    }
    if (!parseStringField(object, "name", parsed.name, false, error)) {
      error = "channel entry " + String(index) + ": " + error;
      return false;
    }
    if (parsed.name.isEmpty()) {
      parsed.name = String("CH") + parsed.channel;
    }
    channels.push_back(parsed);
  }

  NodeConfig temporary;
  temporary.channels = channels;
  temporary.wifiSsid = "x";
  temporary.serverUrl = "http://192.168.1.1";
  temporary.enrollmentTokenId = "enroll-id";
  temporary.enrollmentToken = "1234567890abcdef";
  temporary.nodeName = "node";
  if (!validateBootstrapConfig(temporary, error)) {
    channels.clear();
    return false;
  }
  return true;
}

String channelsToJson(const std::vector<ChannelConfig>& channels, bool pretty) {
  JsonDocument document;
  JsonArray array = document.to<JsonArray>();
  for (const ChannelConfig& channel : channels) {
    JsonObject object = array.add<JsonObject>();
    object["channel"] = channel.channel;
    object["gpio"] = channel.gpio;
    object["name"] = channel.name;
    object["idle_level"] = channel.idleLevel;
    object["active_level"] = channel.activeLevel;
    object["pulse_ms"] = channel.pulseMs;
    object["max_pulse_ms"] = channel.maxPulseMs;
    object["trigger_3v3_supported"] = channel.trigger3v3Supported;
    object["external_driver"] = channel.externalDriver;
  }
  String output;
  if (pretty) {
    serializeJsonPretty(document, output);
  } else {
    serializeJson(document, output);
  }
  return output;
}

String configToJson(const NodeConfig& config) {
  JsonDocument document;
  document["version"] = 1;
  document["wifi_ssid"] = config.wifiSsid;
  document["wifi_password"] = config.wifiPassword;
  document["server_url"] = config.serverUrl;
  document["enrollment_token_id"] = config.enrollmentTokenId;
  document["enrollment_token"] = config.enrollmentToken;
  document["node_id"] = config.nodeId;
  document["name"] = config.nodeName;
  document["token"] = config.token;
  document["force_token"] = config.forceToken;
  JsonArray cidrs = document["allow_cidrs"].to<JsonArray>();
  for (const String& cidr : config.allowCidrs) {
    cidrs.add(cidr);
  }
  JsonArray channelArray = document["channels"].to<JsonArray>();
  for (const ChannelConfig& channel : config.channels) {
    JsonObject object = channelArray.add<JsonObject>();
    object["channel"] = channel.channel;
    object["gpio"] = channel.gpio;
    object["name"] = channel.name;
    object["idle_level"] = channel.idleLevel;
    object["active_level"] = channel.activeLevel;
    object["pulse_ms"] = channel.pulseMs;
    object["max_pulse_ms"] = channel.maxPulseMs;
    object["trigger_3v3_supported"] = channel.trigger3v3Supported;
    object["external_driver"] = channel.externalDriver;
  }
  String output;
  serializeJson(document, output);
  return output;
}

bool configFromJson(const String& input, NodeConfig& config, String& error) {
  error = "";
  config = NodeConfig();
  JsonDocument document;
  const DeserializationError parseError = deserializeJson(document, input);
  if (parseError) {
    error = String("invalid saved config JSON: ") + parseError.c_str();
    return false;
  }
  if (!document.is<JsonObject>()) {
    error = "saved config must be a JSON object";
    return false;
  }
  JsonObject object = document.as<JsonObject>();
  if (!parseStringField(object, "wifi_ssid", config.wifiSsid, true, error) ||
      !parseStringField(object, "wifi_password", config.wifiPassword, false, error) ||
      !parseStringField(object, "server_url", config.serverUrl, false, error) ||
      !parseStringField(object, "enrollment_token_id", config.enrollmentTokenId, false, error) ||
      !parseStringField(object, "enrollment_token", config.enrollmentToken, false, error) ||
      !parseStringField(object, "node_id", config.nodeId, true, error) ||
      !parseStringField(object, "name", config.nodeName, true, error) ||
      !parseStringField(object, "token", config.token, true, error) ||
      !parseStringField(object, "force_token", config.forceToken, true, error)) {
    return false;
  }
  JsonVariantConst cidrValue = object["allow_cidrs"];
  if (!cidrValue.isNull()) {
    if (!cidrValue.is<JsonArray>()) {
      error = "allow_cidrs must be an array";
      return false;
    }
    for (JsonVariantConst cidr : cidrValue.as<JsonArrayConst>()) {
      if (!cidr.is<const char*>()) {
        error = "allow_cidrs entries must be strings";
        return false;
      }
      config.allowCidrs.push_back(String(cidr.as<const char*>()));
    }
  }
  JsonVariantConst channelValue = object["channels"];
  if (!channelValue.is<JsonArray>()) {
    error = "channels must be an array";
    return false;
  }
  String channelJson;
  serializeJson(channelValue, channelJson);
  if (!parseChannelsJson(channelJson, config.channels, error)) {
    return false;
  }
  if (!validateNodeConfig(config, error)) {
    return false;
  }
  config.provisioned = true;
  return true;
}

String htmlEscape(const String& value) {
  String escaped;
  escaped.reserve(value.length() + 16);
  for (size_t i = 0; i < value.length(); ++i) {
    switch (value[i]) {
      case '&':
        escaped += F("&amp;");
        break;
      case '<':
        escaped += F("&lt;");
        break;
      case '>':
        escaped += F("&gt;");
        break;
      case '"':
        escaped += F("&quot;");
        break;
      case '\'':
        escaped += F("&#39;");
        break;
      default:
        escaped += value[i];
        break;
    }
  }
  return escaped;
}

String maskToken(const String& value) {
  if (value.length() <= 4) {
    return "****";
  }
  return String("****") + value.substring(value.length() - 4);
}

}  // namespace powernode
