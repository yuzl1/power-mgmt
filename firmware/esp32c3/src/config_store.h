#pragma once

#include "node_config.h"

namespace powernode {

bool loadNodeConfig(NodeConfig& config, String& error);
bool saveNodeConfig(const NodeConfig& config, String& error);
void clearNodeConfig();
bool loadCandidateWifi(CandidateWifi& candidate, String& error);
bool saveCandidateWifi(const CandidateWifi& candidate, String& error);
void clearCandidateWifi();

// Last management-server address that actually answered, stored as the
// host/address pair so a name that no longer resolves can fall back to the
// address that worked before the reboot.
bool loadLastServerAddress(String& host, String& address);
bool saveLastServerAddress(const String& host, const String& address);

}  // namespace powernode
