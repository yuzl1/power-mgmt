#include "net_utils.h"

namespace powernode {

namespace {

bool parsePart(const String& part, uint8_t& value) {
  if (part.isEmpty() || part.length() > 3) {
    return false;
  }
  uint16_t result = 0;
  for (size_t i = 0; i < part.length(); ++i) {
    const char ch = part[i];
    if (ch < '0' || ch > '9') {
      return false;
    }
    result = static_cast<uint16_t>(result * 10 + (ch - '0'));
    if (result > 255) {
      return false;
    }
  }
  value = static_cast<uint8_t>(result);
  return true;
}

bool parseIpv4(const String& input, uint32_t& hostOrder) {
  int firstDot = input.indexOf('.');
  int secondDot = firstDot < 0 ? -1 : input.indexOf('.', firstDot + 1);
  int thirdDot = secondDot < 0 ? -1 : input.indexOf('.', secondDot + 1);
  if (firstDot < 0 || secondDot < 0 || thirdDot < 0 ||
      input.indexOf('.', thirdDot + 1) >= 0) {
    return false;
  }
  uint8_t a = 0;
  uint8_t b = 0;
  uint8_t c = 0;
  uint8_t d = 0;
  if (!parsePart(input.substring(0, firstDot), a) ||
      !parsePart(input.substring(firstDot + 1, secondDot), b) ||
      !parsePart(input.substring(secondDot + 1, thirdDot), c) ||
      !parsePart(input.substring(thirdDot + 1), d)) {
    return false;
  }
  hostOrder = (static_cast<uint32_t>(a) << 24) |
              (static_cast<uint32_t>(b) << 16) |
              (static_cast<uint32_t>(c) << 8) | static_cast<uint32_t>(d);
  return true;
}

}  // namespace

bool parseIpv4Cidr(const String& input, uint32_t& networkHostOrder, uint8_t& prefix) {
  const String trimmed = input;
  const int slash = trimmed.indexOf('/');
  if (slash <= 0 || slash != trimmed.lastIndexOf('/') ||
      slash == static_cast<int>(trimmed.length()) - 1) {
    return false;
  }
  uint32_t address = 0;
  if (!parseIpv4(trimmed.substring(0, slash), address)) {
    return false;
  }
  const String prefixText = trimmed.substring(slash + 1);
  if (prefixText.isEmpty() || prefixText.length() > 2) {
    return false;
  }
  long parsedPrefix = 0;
  for (size_t i = 0; i < prefixText.length(); ++i) {
    if (prefixText[i] < '0' || prefixText[i] > '9') {
      return false;
    }
    parsedPrefix = parsedPrefix * 10 + (prefixText[i] - '0');
  }
  if (parsedPrefix < 0 || parsedPrefix > 32) {
    return false;
  }
  prefix = static_cast<uint8_t>(parsedPrefix);
  const uint32_t mask =
      prefix == 0 ? 0u : static_cast<uint32_t>(0xFFFFFFFFu << (32 - prefix));
  networkHostOrder = address & mask;
  return true;
}

bool isIpv4InCidr(const String& ipText, const String& cidrText) {
  uint32_t address = 0;
  uint32_t network = 0;
  uint8_t prefix = 0;
  if (!parseIpv4(ipText, address) || !parseIpv4Cidr(cidrText, network, prefix)) {
    return false;
  }
  const uint32_t mask =
      prefix == 0 ? 0u : static_cast<uint32_t>(0xFFFFFFFFu << (32 - prefix));
  return (address & mask) == network;
}

bool isIpv4InCidrs(const String& ipText, const std::vector<String>& cidrs) {
  if (cidrs.empty()) {
    return true;
  }
  for (const String& cidr : cidrs) {
    if (isIpv4InCidr(ipText, cidr)) {
      return true;
    }
  }
  return false;
}

String ipAddressToString(const uint8_t octets[4]) {
  return String(octets[0]) + "." + String(octets[1]) + "." + String(octets[2]) +
         "." + String(octets[3]);
}

}  // namespace powernode
