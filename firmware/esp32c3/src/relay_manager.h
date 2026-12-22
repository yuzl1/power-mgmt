#pragma once

#include "node_config.h"

#include <Arduino.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

#include <cstdint>
#include <vector>

namespace powernode {

enum class PulseMode {
  kShortPulse,
  kForceOff,
};

enum class StartStatus {
  kOk,
  kNotFound,
  kBusy,
  kFault,
  kActiveLevelMismatch,
  kOutOfRange,
};

struct StartOutcome {
  StartStatus status = StartStatus::kNotFound;
  uint32_t appliedMs = 0;
  uint64_t busyUntilReportMs = 0;
};

struct ChannelSnapshot {
  uint16_t channel = 0;
  int gpio = -1;
  String name;
  uint8_t idleLevel = 0;
  uint8_t activeLevel = 0;
  uint8_t level = 0;
  bool busy = false;
  uint64_t busyUntilReportMs = 0;
  uint64_t pulses = 0;
  uint32_t lastPulseMs = 0;
  bool fault = false;
};

class RelayManager {
 public:
  bool begin(const std::vector<ChannelConfig>& channels, String& error);
  void startGuardTask();
  void tick();

  StartOutcome startPulse(uint16_t channel,
                          uint32_t durationMs,
                          int expectedActiveLevel,
                          PulseMode mode);
  bool release(uint16_t channel);
  void releaseAll();
  bool anyBusy();
  void setOtaLocked(bool locked);
  bool otaLocked() const { return otaLocked_; }
  bool usesGpio(int gpio) const;
  std::vector<ChannelSnapshot> snapshot();

 private:
  struct RuntimeChannel {
    ChannelConfig config;
    uint8_t level = 0;
    bool busy = false;
    bool fault = false;
    uint32_t deadlineMs = 0;
    uint64_t pulses = 0;
    uint32_t lastPulseMs = 0;
  };

  static bool timeReached(uint32_t now, uint32_t deadline);
  void expireDueLocked(RuntimeChannel& channel, uint32_t now);
  uint64_t busyUntilReportMsLocked(const RuntimeChannel& channel, uint32_t now);

  std::vector<RuntimeChannel> channels_;
  SemaphoreHandle_t mutex_ = nullptr;
  TaskHandle_t guardTask_ = nullptr;
  volatile bool otaLocked_ = false;
};

}  // namespace powernode
