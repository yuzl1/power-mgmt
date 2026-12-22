#pragma once

#include "node_config.h"

namespace powernode {

bool loadNodeConfig(NodeConfig& config, String& error);
bool saveNodeConfig(const NodeConfig& config, String& error);
void clearNodeConfig();
bool loadCandidateWifi(CandidateWifi& candidate, String& error);
bool saveCandidateWifi(const CandidateWifi& candidate, String& error);
void clearCandidateWifi();

}  // namespace powernode
