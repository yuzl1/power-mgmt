#include "relay_manager.h"

#include "clock_util.h"

#include <esp_task_wdt.h>

namespace powernode {

bool RelayManager::timeReached(uint32_t now, uint32_t deadline) {
  return static_cast<int32_t>(now - deadline) >= 0;
}

void RelayManager::expireDueLocked(RuntimeChannel& channel, uint32_t now) {
  if (channel.busy && timeReached(now, channel.deadlineMs)) {
    digitalWrite(channel.config.gpio, channel.config.idleLevel);
    channel.level = channel.config.idleLevel;
    channel.busy = false;
    channel.deadlineMs = 0;
  }
}

uint64_t RelayManager::busyUntilReportMsLocked(const RuntimeChannel& channel,
                                               uint32_t now) {
  if (!channel.busy) {
    return 0;
  }
  const uint32_t remainingMs = channel.deadlineMs - now;
  return reportTimeMs() + remainingMs;
}

bool RelayManager::begin(const std::vector<ChannelConfig>& channels, String& error) {
  error = "";
  if (mutex_ == nullptr) {
    mutex_ = xSemaphoreCreateMutex();
    if (mutex_ == nullptr) {
      error = "unable to create relay mutex";
      return false;
    }
  }
  if (xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    error = "unable to lock relay state";
    return false;
  }
  channels_.clear();
  channels_.reserve(channels.size());
  for (const ChannelConfig& config : channels) {
    RuntimeChannel runtime;
    runtime.config = config;
    runtime.level = config.idleLevel;
    runtime.busy = false;
    runtime.fault = false;
    runtime.deadlineMs = 0;
    runtime.pulses = 0;
    runtime.lastPulseMs = 0;
    digitalWrite(config.gpio, config.idleLevel);
    pinMode(config.gpio, OUTPUT);
    digitalWrite(config.gpio, config.idleLevel);
    channels_.push_back(runtime);
  }
  xSemaphoreGive(mutex_);
  return true;
}

namespace {
RelayManager* g_guardManager = nullptr;

void relayGuardTask(void*) {
  if (g_guardManager != nullptr) {
    esp_task_wdt_add(nullptr);
    for (;;) {
      esp_task_wdt_reset();
      g_guardManager->tick();
      vTaskDelay(pdMS_TO_TICKS(5));
    }
  }
  vTaskDelete(nullptr);
}
}  // namespace

void RelayManager::startGuardTask() {
  if (guardTask_ != nullptr) {
    return;
  }
  g_guardManager = this;
  const BaseType_t created =
      xTaskCreate(relayGuardTask, "relay-guard", 3072, nullptr, 5, &guardTask_);
  if (created != pdPASS) {
    guardTask_ = nullptr;
    Serial.println("[relay] WARNING: guard task could not be created; loop() fallback active");
  }
}

void RelayManager::tick() {
  if (mutex_ == nullptr) {
    return;
  }
  if (xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return;
  }
  const uint32_t now = millis();
  for (RuntimeChannel& channel : channels_) {
    expireDueLocked(channel, now);
  }
  xSemaphoreGive(mutex_);
}

StartOutcome RelayManager::startPulse(uint16_t channelNumber,
                                      uint32_t durationMs,
                                      int expectedActiveLevel,
                                      PulseMode mode) {
  StartOutcome outcome;
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return outcome;
  }

  const uint32_t now = millis();
  RuntimeChannel* target = nullptr;
  for (RuntimeChannel& channel : channels_) {
    expireDueLocked(channel, now);
    if (channel.config.channel == channelNumber) {
      target = &channel;
      break;
    }
  }
  if (target == nullptr) {
    outcome.status = StartStatus::kNotFound;
    xSemaphoreGive(mutex_);
    return outcome;
  }
  if (otaLocked_) {
    outcome.status = StartStatus::kFault;
    xSemaphoreGive(mutex_);
    return outcome;
  }
  if (target->fault) {
    outcome.status = StartStatus::kFault;
    xSemaphoreGive(mutex_);
    return outcome;
  }
  if (target->busy) {
    outcome.status = StartStatus::kBusy;
    outcome.busyUntilReportMs = busyUntilReportMsLocked(*target, now);
    xSemaphoreGive(mutex_);
    return outcome;
  }
  if (mode == PulseMode::kShortPulse) {
    if (expectedActiveLevel >= 0 &&
        expectedActiveLevel != target->config.activeLevel) {
      outcome.status = StartStatus::kActiveLevelMismatch;
      xSemaphoreGive(mutex_);
      return outcome;
    }
    const uint32_t maximum = target->config.maxPulseMs < kMaxShortPulseMs
                                 ? target->config.maxPulseMs
                                 : kMaxShortPulseMs;
    if (durationMs < kMinPulseMs || durationMs > maximum) {
      outcome.status = StartStatus::kOutOfRange;
      xSemaphoreGive(mutex_);
      return outcome;
    }
  } else {
    if (durationMs < kMinForceOffMs || durationMs > kMaxForceOffMs) {
      outcome.status = StartStatus::kOutOfRange;
      xSemaphoreGive(mutex_);
      return outcome;
    }
  }

  target->level = target->config.activeLevel;
  target->busy = true;
  target->deadlineMs = now + durationMs;
  target->pulses += 1;
  target->lastPulseMs = durationMs;
  digitalWrite(target->config.gpio, target->config.activeLevel);
  outcome.status = StartStatus::kOk;
  outcome.appliedMs = durationMs;
  outcome.busyUntilReportMs = busyUntilReportMsLocked(*target, now);
  xSemaphoreGive(mutex_);
  return outcome;
}

bool RelayManager::release(uint16_t channelNumber) {
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return false;
  }
  const uint32_t now = millis();
  bool found = false;
  for (RuntimeChannel& channel : channels_) {
    expireDueLocked(channel, now);
    if (channel.config.channel == channelNumber) {
      digitalWrite(channel.config.gpio, channel.config.idleLevel);
      channel.level = channel.config.idleLevel;
      channel.busy = false;
      channel.deadlineMs = 0;
      found = true;
      break;
    }
  }
  xSemaphoreGive(mutex_);
  return found;
}

void RelayManager::releaseAll() {
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return;
  }
  for (RuntimeChannel& channel : channels_) {
    digitalWrite(channel.config.gpio, channel.config.idleLevel);
    channel.level = channel.config.idleLevel;
    channel.busy = false;
    channel.deadlineMs = 0;
  }
  xSemaphoreGive(mutex_);
}

bool RelayManager::anyBusy() {
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return false;
  }
  const uint32_t now = millis();
  bool busy = false;
  for (RuntimeChannel& channel : channels_) {
    expireDueLocked(channel, now);
    busy = busy || channel.busy;
  }
  xSemaphoreGive(mutex_);
  return busy;
}

bool RelayManager::usesGpio(int gpio) const {
  for (const RuntimeChannel& channel : channels_) {
    if (channel.config.gpio == gpio) {
      return true;
    }
  }
  return false;
}

void RelayManager::setOtaLocked(bool locked) {
  otaLocked_ = locked;
  if (locked) {
    releaseAll();
  }
}

std::vector<ChannelSnapshot> RelayManager::snapshot() {
  std::vector<ChannelSnapshot> result;
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return result;
  }
  const uint32_t now = millis();
  result.reserve(channels_.size());
  for (RuntimeChannel& channel : channels_) {
    expireDueLocked(channel, now);
    ChannelSnapshot item;
    item.channel = channel.config.channel;
    item.gpio = channel.config.gpio;
    item.name = channel.config.name;
    item.idleLevel = channel.config.idleLevel;
    item.activeLevel = channel.config.activeLevel;
    item.level =
        channel.busy ? channel.config.activeLevel : channel.config.idleLevel;
    item.busy = channel.busy;
    item.busyUntilReportMs =
        channel.busy ? busyUntilReportMsLocked(channel, now) : 0;
    item.pulses = channel.pulses;
    item.lastPulseMs = channel.lastPulseMs;
    item.fault = channel.fault;
    result.push_back(item);
  }
  xSemaphoreGive(mutex_);
  return result;
}

}  // namespace powernode
