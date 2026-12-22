#pragma once

#include <cstdint>

namespace powernode {

uint64_t uptimeMs();
bool wallClockMs(int64_t& timestampMs);
uint64_t reportTimeMs();

}  // namespace powernode
