#include "clock_util.h"

#include <esp_timer.h>
#include <time.h>

namespace powernode {

uint64_t uptimeMs() {
  return static_cast<uint64_t>(esp_timer_get_time() / 1000LL);
}

bool wallClockMs(int64_t& timestampMs) {
  const time_t now = time(nullptr);
  if (now < 1700000000) {
    return false;
  }
  timestampMs = static_cast<int64_t>(now) * 1000LL;
  return true;
}

uint64_t reportTimeMs() {
  int64_t wall = 0;
  if (wallClockMs(wall)) {
    return static_cast<uint64_t>(wall);
  }
  return uptimeMs();
}

}  // namespace powernode
