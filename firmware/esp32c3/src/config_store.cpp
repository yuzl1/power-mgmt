#include "config_store.h"

#include <ArduinoJson.h>
#include <Preferences.h>

#include <cstring>
#include <vector>

namespace powernode {

namespace {

constexpr const char* kNamespace = "powernode";
constexpr const char* kSlotAKey = "cfg_a";
constexpr const char* kSlotBKey = "cfg_b";
constexpr const char* kActiveKey = "cfg_active";
constexpr const char* kCandidateKey = "cand_wifi";
constexpr const char* kLastServerKey = "srv_last";
constexpr uint32_t kBlobMagic = 0x504E4232u;
constexpr uint16_t kBlobFormatVersion = 2;
constexpr size_t kBlobHeaderSize = 12;
constexpr size_t kMaxBlobBytes = 4096;
constexpr size_t kMaxCidrs = 16;
constexpr size_t kMaxCidrBytes = 32;

class BlobWriter {
 public:
  BlobWriter(std::vector<uint8_t>& buffer, size_t limit)
      : buffer_(buffer), limit_(limit) {}

  bool ok() const { return ok_; }

  void writeU8(uint8_t value) {
    if (!ensure(1)) {
      return;
    }
    buffer_.push_back(value);
  }

  void writeU16(uint16_t value) {
    if (!ensure(2)) {
      return;
    }
    buffer_.push_back(static_cast<uint8_t>(value & 0xffu));
    buffer_.push_back(static_cast<uint8_t>((value >> 8) & 0xffu));
  }

  void writeU32(uint32_t value) {
    if (!ensure(4)) {
      return;
    }
    buffer_.push_back(static_cast<uint8_t>(value & 0xffu));
    buffer_.push_back(static_cast<uint8_t>((value >> 8) & 0xffu));
    buffer_.push_back(static_cast<uint8_t>((value >> 16) & 0xffu));
    buffer_.push_back(static_cast<uint8_t>((value >> 24) & 0xffu));
  }

  void writeString(const String& value, size_t maxLength) {
    if (!ok_ || value.length() > maxLength || value.length() > 255) {
      ok_ = false;
      return;
    }
    writeU8(static_cast<uint8_t>(value.length()));
    if (!ok_ || !ensure(value.length())) {
      ok_ = false;
      return;
    }
    for (size_t i = 0; i < value.length(); ++i) {
      buffer_.push_back(static_cast<uint8_t>(value[i]));
    }
  }

 private:
  bool ensure(size_t additional) {
    if (!ok_ || buffer_.size() + additional > limit_) {
      ok_ = false;
      return false;
    }
    return true;
  }

  std::vector<uint8_t>& buffer_;
  size_t limit_;
  bool ok_ = true;
};

class BlobReader {
 public:
  BlobReader(const uint8_t* data, size_t length)
      : data_(data), length_(length) {}

  bool ok() const { return ok_; }
  bool finished() const { return ok_ && offset_ == length_; }

  uint8_t readU8() {
    if (!ensure(1)) {
      return 0;
    }
    return data_[offset_++];
  }

  uint16_t readU16() {
    if (!ensure(2)) {
      return 0;
    }
    const uint16_t value =
        static_cast<uint16_t>(data_[offset_]) |
        (static_cast<uint16_t>(data_[offset_ + 1]) << 8);
    offset_ += 2;
    return value;
  }

  uint32_t readU32() {
    if (!ensure(4)) {
      return 0;
    }
    const uint32_t value =
        static_cast<uint32_t>(data_[offset_]) |
        (static_cast<uint32_t>(data_[offset_ + 1]) << 8) |
        (static_cast<uint32_t>(data_[offset_ + 2]) << 16) |
        (static_cast<uint32_t>(data_[offset_ + 3]) << 24);
    offset_ += 4;
    return value;
  }

  String readString(size_t maxLength) {
    const uint8_t length = readU8();
    if (!ok_ || length > maxLength || !ensure(length)) {
      ok_ = false;
      return String();
    }
    String value;
    value.reserve(length);
    for (size_t i = 0; i < length; ++i) {
      value += static_cast<char>(data_[offset_ + i]);
    }
    offset_ += length;
    return value;
  }

 private:
  bool ensure(size_t additional) {
    if (!ok_ || offset_ + additional > length_) {
      ok_ = false;
      return false;
    }
    return true;
  }

  const uint8_t* data_;
  size_t length_;
  size_t offset_ = 0;
  bool ok_ = true;
};

uint32_t crc32(const uint8_t* data, size_t length) {
  uint32_t crc = 0xffffffffu;
  for (size_t i = 0; i < length; ++i) {
    crc ^= data[i];
    for (int bit = 0; bit < 8; ++bit) {
      const uint32_t mask = 0u - (crc & 1u);
      crc = (crc >> 1) ^ (0xedb88320u & mask);
    }
  }
  return ~crc;
}

void writeHeaderU16(std::vector<uint8_t>& buffer, size_t offset, uint16_t value) {
  buffer[offset] = static_cast<uint8_t>(value & 0xffu);
  buffer[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xffu);
}

void writeHeaderU32(std::vector<uint8_t>& buffer, size_t offset, uint32_t value) {
  buffer[offset] = static_cast<uint8_t>(value & 0xffu);
  buffer[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xffu);
  buffer[offset + 2] = static_cast<uint8_t>((value >> 16) & 0xffu);
  buffer[offset + 3] = static_cast<uint8_t>((value >> 24) & 0xffu);
}

uint16_t readHeaderU16(const std::vector<uint8_t>& buffer, size_t offset) {
  return static_cast<uint16_t>(buffer[offset]) |
         (static_cast<uint16_t>(buffer[offset + 1]) << 8);
}

uint32_t readHeaderU32(const std::vector<uint8_t>& buffer, size_t offset) {
  return static_cast<uint32_t>(buffer[offset]) |
         (static_cast<uint32_t>(buffer[offset + 1]) << 8) |
         (static_cast<uint32_t>(buffer[offset + 2]) << 16) |
         (static_cast<uint32_t>(buffer[offset + 3]) << 24);
}

std::vector<uint8_t> encodeConfig(const NodeConfig& config) {
  std::vector<uint8_t> buffer(kBlobHeaderSize, 0);
  buffer.reserve(2048);
  BlobWriter writer(buffer, kMaxBlobBytes);

  writer.writeString(config.wifiSsid, 32);
  writer.writeString(config.wifiPassword, 64);
  writer.writeString(config.nodeId, 64);
  writer.writeString(config.nodeName, 100);
  writer.writeString(config.token, 128);
  writer.writeString(config.forceToken, 128);
  writer.writeString(config.serverUrl, 200);
  writer.writeString(config.enrollmentTokenId, 64);
  writer.writeString(config.enrollmentToken, 128);

  writer.writeU8(static_cast<uint8_t>(config.allowCidrs.size()));
  for (const String& cidr : config.allowCidrs) {
    writer.writeString(cidr, kMaxCidrBytes);
  }

  writer.writeU8(static_cast<uint8_t>(config.channels.size()));
  for (const ChannelConfig& channel : config.channels) {
    writer.writeU16(channel.channel);
    writer.writeU8(static_cast<uint8_t>(channel.gpio));
    writer.writeU8(channel.idleLevel);
    writer.writeU8(channel.activeLevel);
    writer.writeU32(channel.pulseMs);
    writer.writeU32(channel.maxPulseMs);
    writer.writeU8(channel.trigger3v3Supported ? 1 : 0);
    writer.writeU8(channel.externalDriver ? 1 : 0);
    writer.writeString(channel.name, 64);
  }

  if (!writer.ok()) {
    return {};
  }

  writeHeaderU32(buffer, 0, kBlobMagic);
  writeHeaderU16(buffer, 4, kBlobFormatVersion);
  writeHeaderU16(buffer, 6, 0);
  const uint32_t checksum =
      crc32(buffer.data() + kBlobHeaderSize,
            buffer.size() - kBlobHeaderSize);
  writeHeaderU32(buffer, 8, checksum);
  return buffer;
}

bool decodeConfig(const std::vector<uint8_t>& buffer,
                  NodeConfig& config,
                  String& error) {
  error = "";
  if (buffer.size() < kBlobHeaderSize) {
    error = "stored configuration header is incomplete";
    return false;
  }
  if (readHeaderU32(buffer, 0) != kBlobMagic) {
    error = "stored configuration has an unknown format";
    return false;
  }
  const uint16_t formatVersion = readHeaderU16(buffer, 4);
  if (formatVersion != 1 && formatVersion != kBlobFormatVersion) {
    error = "stored configuration version is not supported";
    return false;
  }
  const uint32_t expectedChecksum = readHeaderU32(buffer, 8);
  const uint32_t actualChecksum =
      crc32(buffer.data() + kBlobHeaderSize,
            buffer.size() - kBlobHeaderSize);
  if (expectedChecksum != actualChecksum) {
    error = "stored configuration checksum mismatch";
    return false;
  }

  BlobReader reader(buffer.data() + kBlobHeaderSize,
                    buffer.size() - kBlobHeaderSize);
  NodeConfig candidate;
  candidate.provisioned = true;
  candidate.wifiSsid = reader.readString(32);
  candidate.wifiPassword = reader.readString(64);
  candidate.nodeId = reader.readString(64);
  candidate.nodeName = reader.readString(100);
  candidate.token = reader.readString(128);
  candidate.forceToken = reader.readString(128);
  if (formatVersion >= 2) {
    candidate.serverUrl = reader.readString(200);
    candidate.enrollmentTokenId = reader.readString(64);
    candidate.enrollmentToken = reader.readString(128);
  }

  const uint8_t cidrCount = reader.readU8();
  if (!reader.ok() || cidrCount > kMaxCidrs) {
    error = "stored configuration has an invalid CIDR list";
    return false;
  }
  candidate.allowCidrs.reserve(cidrCount);
  for (uint8_t i = 0; i < cidrCount; ++i) {
    candidate.allowCidrs.push_back(reader.readString(kMaxCidrBytes));
  }

  const uint8_t channelCount = reader.readU8();
  if (!reader.ok() || channelCount == 0 || channelCount > kMaxChannels) {
    error = "stored configuration has an invalid channel list";
    return false;
  }
  candidate.channels.reserve(channelCount);
  for (uint8_t i = 0; i < channelCount; ++i) {
    ChannelConfig channel;
    channel.channel = reader.readU16();
    channel.gpio = static_cast<int>(reader.readU8());
    channel.idleLevel = reader.readU8();
    channel.activeLevel = reader.readU8();
    channel.pulseMs = reader.readU32();
    channel.maxPulseMs = reader.readU32();
    if (formatVersion >= 2) {
      channel.trigger3v3Supported = reader.readU8() != 0;
      channel.externalDriver = reader.readU8() != 0;
    }
    channel.name = reader.readString(64);
    candidate.channels.push_back(channel);
  }

  if (!reader.finished()) {
    error = "stored configuration has an invalid length";
    return false;
  }
  const bool valid = candidate.isEnrolled()
                         ? validateNodeConfig(candidate, error)
                         : validateBootstrapConfig(candidate, error);
  if (!valid) {
    error = String("stored configuration is invalid: ") + error;
    return false;
  }
  config = candidate;
  return true;
}

}  // namespace

bool loadNodeConfig(NodeConfig& config, String& error) {
  error = "";
  config = NodeConfig();
  Preferences preferences;
  if (!preferences.begin(kNamespace, true)) {
    error = "node is not provisioned";
    return false;
  }

  const uint8_t activeSlot = preferences.getUChar(kActiveKey, 0) == 0 ? 0 : 1;
  bool anyStored = false;
  for (uint8_t attempt = 0; attempt < 2; ++attempt) {
    const uint8_t slot = attempt == 0 ? activeSlot : (activeSlot == 0 ? 1 : 0);
    const char* key = slot == 0 ? kSlotAKey : kSlotBKey;
    const size_t storedLength = preferences.getBytesLength(key);
    if (storedLength == 0) {
      continue;
    }
    anyStored = true;
    if (storedLength > kMaxBlobBytes) {
      continue;
    }
    std::vector<uint8_t> blob(storedLength);
    if (preferences.getBytes(key, blob.data(), storedLength) != storedLength) {
      continue;
    }
    if (decodeConfig(blob, config, error)) {
      preferences.end();
      return true;
    }
  }
  preferences.end();
  error = anyStored ? "stored configuration is corrupt" : "node is not provisioned";
  return false;
}

bool saveNodeConfig(const NodeConfig& config, String& error) {
  error = "";
  const bool valid = config.isEnrolled() ? validateNodeConfig(config, error)
                                         : validateBootstrapConfig(config, error);
  if (!valid) {
    return false;
  }
  const std::vector<uint8_t> blob = encodeConfig(config);
  if (blob.empty()) {
    error = "configuration is too large for NVS storage";
    return false;
  }

  Preferences preferences;
  if (!preferences.begin(kNamespace, false)) {
    error = "unable to open NVS namespace for writing";
    return false;
  }
  const uint8_t activeSlot = preferences.getUChar(kActiveKey, 0) == 0 ? 0 : 1;
  const uint8_t targetSlot = activeSlot == 0 ? 1 : 0;
  const char* targetKey = targetSlot == 0 ? kSlotAKey : kSlotBKey;
  const size_t written =
      preferences.putBytes(targetKey, blob.data(), blob.size());
  if (written != blob.size()) {
    preferences.end();
    error = "NVS write failed";
    return false;
  }

  std::vector<uint8_t> verification(blob.size());
  const size_t verified =
      preferences.getBytes(targetKey, verification.data(), verification.size());
  if (verified != blob.size() ||
      std::memcmp(verification.data(), blob.data(), blob.size()) != 0) {
    preferences.end();
    error = "NVS read-back verification failed";
    return false;
  }
  if (preferences.putUChar(kActiveKey, targetSlot) != 1) {
    preferences.end();
    error = "NVS active slot update failed";
    return false;
  }
  preferences.end();
  return true;
}

void clearNodeConfig() {
  Preferences preferences;
  if (preferences.begin(kNamespace, false)) {
    preferences.clear();
    preferences.end();
  }
}

bool loadCandidateWifi(CandidateWifi& candidate, String& error) {
  error = "";
  candidate = CandidateWifi();
  Preferences preferences;
  if (!preferences.begin(kNamespace, true)) {
    return false;
  }
  const String stored = preferences.getString(kCandidateKey, "");
  preferences.end();
  if (stored.isEmpty()) {
    return false;
  }
  JsonDocument document;
  if (deserializeJson(document, stored) || !document.is<JsonObject>()) {
    error = "stored candidate Wi-Fi is corrupt";
    return false;
  }
  const char* ssid = document["ssid"];
  const char* password = document["password"];
  if (ssid == nullptr || password == nullptr) {
    error = "stored candidate Wi-Fi is incomplete";
    return false;
  }
  candidate.ssid = String(ssid);
  candidate.password = String(password);
  if (candidate.ssid.isEmpty() || candidate.ssid.length() > 32 ||
      candidate.password.length() > 64 ||
      (!candidate.password.isEmpty() && candidate.password.length() < 8)) {
    error = "stored candidate Wi-Fi is invalid";
    candidate = CandidateWifi();
    return false;
  }
  candidate.present = true;
  return true;
}

bool saveCandidateWifi(const CandidateWifi& candidate, String& error) {
  error = "";
  if (candidate.ssid.isEmpty() || candidate.ssid.length() > 32) {
    error = "candidate Wi-Fi SSID must contain 1 to 32 bytes";
    return false;
  }
  if (!candidate.password.isEmpty() &&
      (candidate.password.length() < 8 || candidate.password.length() > 64)) {
    error = "candidate Wi-Fi password must be empty or 8 to 64 characters";
    return false;
  }
  for (size_t i = 0; i < candidate.ssid.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(candidate.ssid[i]);
    if (ch < 0x20 || ch == 0x7f) {
      error = "candidate Wi-Fi SSID contains control characters";
      return false;
    }
  }
  JsonDocument document;
  document["ssid"] = candidate.ssid;
  document["password"] = candidate.password;
  String serialized;
  serializeJson(document, serialized);
  Preferences preferences;
  if (!preferences.begin(kNamespace, false)) {
    error = "unable to open NVS namespace for candidate Wi-Fi";
    return false;
  }
  const size_t written = preferences.putString(kCandidateKey, serialized);
  preferences.end();
  if (written == 0) {
    error = "NVS write failed for candidate Wi-Fi";
    return false;
  }
  return true;
}

void clearCandidateWifi() {
  Preferences preferences;
  if (preferences.begin(kNamespace, false)) {
    preferences.remove(kCandidateKey);
    preferences.end();
  }
}

bool loadLastServerAddress(String& host, String& address) {
  host = "";
  address = "";
  Preferences preferences;
  if (!preferences.begin(kNamespace, true)) {
    return false;
  }
  const String stored = preferences.getString(kLastServerKey, "");
  preferences.end();
  const int separator = stored.indexOf('=');
  if (separator <= 0 || separator + 1 >= static_cast<int>(stored.length())) {
    return false;
  }
  host = stored.substring(0, separator);
  address = stored.substring(separator + 1);
  return host.length() <= 200 && address.length() <= 64;
}

bool saveLastServerAddress(const String& host, const String& address) {
  if (host.isEmpty() || address.isEmpty() || host.length() > 200 ||
      address.length() > 64) {
    return false;
  }
  Preferences preferences;
  if (!preferences.begin(kNamespace, false)) {
    return false;
  }
  const size_t written =
      preferences.putString(kLastServerKey, host + "=" + address);
  preferences.end();
  return written > 0;
}

}  // namespace powernode
