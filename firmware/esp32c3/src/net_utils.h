#pragma once

#include <Arduino.h>

#include <cstdint>
#include <vector>

namespace powernode {

bool parseIpv4Cidr(const String& input, uint32_t& networkHostOrder, uint8_t& prefix);
bool isIpv4InCidr(const String& ipText, const String& cidrText);
bool isIpv4InCidrs(const String& ipText, const std::vector<String>& cidrs);
String ipAddressToString(const uint8_t octets[4]);

}  // namespace powernode
