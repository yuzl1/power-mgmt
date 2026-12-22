#include "auth_guard.h"

#include "clock_util.h"
#include "net_utils.h"

#include <mbedtls/md.h>

namespace powernode {

namespace {

bool sha256Bytes(const uint8_t* data, size_t length, uint8_t output[32]) {
  const mbedtls_md_info_t* info =
      mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
  return info != nullptr &&
         mbedtls_md(info, data, length, output) == 0;
}

bool hmacSha256(const String& token,
                const String& canonical,
                uint8_t output[32]) {
  const mbedtls_md_info_t* info =
      mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
  return info != nullptr &&
         mbedtls_md_hmac(
             info,
             reinterpret_cast<const unsigned char*>(token.c_str()),
             token.length(),
             reinterpret_cast<const unsigned char*>(canonical.c_str()),
             canonical.length(),
             output) == 0;
}

int hexValue(char ch) {
  if (ch >= '0' && ch <= '9') {
    return ch - '0';
  }
  if (ch >= 'a' && ch <= 'f') {
    return ch - 'a' + 10;
  }
  if (ch >= 'A' && ch <= 'F') {
    return ch - 'A' + 10;
  }
  return -1;
}

bool decodeHex32(const String& hex, uint8_t output[32]) {
  if (hex.length() != 64) {
    return false;
  }
  for (size_t i = 0; i < 32; ++i) {
    const int high = hexValue(hex[i * 2]);
    const int low = hexValue(hex[i * 2 + 1]);
    if (high < 0 || low < 0) {
      return false;
    }
    output[i] = static_cast<uint8_t>((high << 4) | low);
  }
  return true;
}

bool constantTimeEqual(const uint8_t* left,
                       const uint8_t* right,
                       size_t length) {
  uint8_t difference = 0;
  for (size_t i = 0; i < length; ++i) {
    difference |= left[i] ^ right[i];
  }
  return difference == 0;
}

bool parseTimestamp(const String& input, int64_t& value) {
  if (input.isEmpty() || input.length() > 19) {
    return false;
  }
  int64_t parsed = 0;
  for (size_t i = 0; i < input.length(); ++i) {
    const char ch = input[i];
    if (ch < '0' || ch > '9') {
      return false;
    }
    const int digit = ch - '0';
    if (parsed > (INT64_MAX - digit) / 10) {
      return false;
    }
    parsed = parsed * 10 + digit;
  }
  value = parsed;
  return true;
}

bool nonceIsValid(const String& nonce) {
  if (nonce.isEmpty() || nonce.length() > 128) {
    return false;
  }
  for (size_t i = 0; i < nonce.length(); ++i) {
    const unsigned char ch = static_cast<unsigned char>(nonce[i]);
    if (ch < 0x21 || ch > 0x7e) {
      return false;
    }
  }
  return true;
}

AuthResult failure(int status, const char* code, const char* message) {
  AuthResult result;
  result.ok = false;
  result.status = status;
  result.code = code;
  result.message = message;
  return result;
}

}  // namespace

String sha256Hex(const String& data) {
  uint8_t digest[32] = {};
  if (!sha256Bytes(
          reinterpret_cast<const uint8_t*>(data.c_str()),
          data.length(),
          digest)) {
    return String();
  }
  static const char* kHex = "0123456789abcdef";
  String output;
  output.reserve(64);
  for (uint8_t byte : digest) {
    output += kHex[(byte >> 4) & 0x0f];
    output += kHex[byte & 0x0f];
  }
  return output;
}

String signNodeRequest(const String& token,
                       const String& method,
                       const String& path,
                       int64_t timestampMs,
                       const String& nonce,
                       const String& body) {
  const String canonical = method + "\n" + path + "\n" +
                           String(timestampMs) + "\n" + nonce + "\n" +
                           sha256Hex(body);
  uint8_t signature[32] = {};
  if (!hmacSha256(token, canonical, signature)) {
    return String();
  }
  static const char* kHex = "0123456789abcdef";
  String output;
  output.reserve(64);
  for (uint8_t byte : signature) {
    output += kHex[(byte >> 4) & 0x0f];
    output += kHex[byte & 0x0f];
  }
  return output;
}

String randomNonceHex() {
  static const char* kHex = "0123456789abcdef";
  String nonce;
  nonce.reserve(32);
  for (int i = 0; i < 4; ++i) {
    uint32_t value = esp_random();
    for (int shift = 28; shift >= 0; shift -= 4) {
      nonce += kHex[(value >> shift) & 0x0f];
    }
  }
  return nonce;
}

AuthResult authenticateSignedRequest(WebServer& server,
                                     const NodeConfig& config,
                                     ReplayGuard& replayGuard,
                                     const String& method,
                                     const String& path,
                                     const String& body,
                                     bool forceToken) {
  const IPAddress remote = server.client().remoteIP();
  const uint8_t octets[4] = {remote[0], remote[1], remote[2], remote[3]};
  if (!isIpv4InCidrs(ipAddressToString(octets), config.allowCidrs)) {
    return failure(403, "CIDR_DENIED", "client source is not allowed");
  }

  const String suppliedNodeId = server.header("X-Node-Id");
  if (suppliedNodeId.isEmpty() || suppliedNodeId != config.nodeId) {
    return failure(401, "INVALID_NODE_ID", "unknown node id");
  }

  const String timestampText = server.header("X-Timestamp");
  int64_t requestTimestamp = 0;
  if (!parseTimestamp(timestampText, requestTimestamp)) {
    return failure(401, "INVALID_TIMESTAMP", "invalid timestamp");
  }
  int64_t nowWallMs = 0;
  if (!wallClockMs(nowWallMs)) {
    return failure(
        503, "CLOCK_NOT_SYNCED", "node clock is not synchronized via SNTP");
  }
  if (requestTimestamp < nowWallMs - static_cast<int64_t>(kMaxClockSkewMs) ||
      requestTimestamp > nowWallMs + static_cast<int64_t>(kMaxClockSkewMs)) {
    return failure(
        401, "TIMESTAMP_OUT_OF_RANGE", "timestamp outside allowed clock skew");
  }

  const String nonce = server.header("X-Nonce");
  if (!nonceIsValid(nonce)) {
    return failure(401, "INVALID_NONCE", "invalid nonce");
  }
  const String signatureHex = server.header("X-Signature");
  uint8_t suppliedSignature[32] = {};
  if (!decodeHex32(signatureHex, suppliedSignature)) {
    return failure(401, "INVALID_SIGNATURE", "invalid signature");
  }

  const String token = forceToken ? config.forceToken : config.token;
  const String canonical = method + "\n" + path + "\n" + timestampText + "\n" +
                           nonce + "\n" + sha256Hex(body);
  uint8_t expectedSignature[32] = {};
  if (!hmacSha256(token, canonical, expectedSignature) ||
      !constantTimeEqual(expectedSignature, suppliedSignature, 32)) {
    return failure(401, "INVALID_SIGNATURE", "invalid signature");
  }

  const NonceResult nonceResult = replayGuard.acceptNonce(nonce, uptimeMs());
  if (nonceResult == NonceResult::kReplay) {
    return failure(401, "NONCE_REPLAYED", "replayed nonce");
  }
  if (nonceResult == NonceResult::kCacheFull) {
    return failure(
        503, "REPLAY_CACHE_FULL", "replay cache is full; retry later");
  }

  AuthResult result;
  result.ok = true;
  result.status = 200;
  result.code = "OK";
  result.message = "ok";
  return result;
}

}  // namespace powernode
