#pragma once

#include "relay_manager.h"

#include <Arduino.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

namespace powernode {

struct OtaSnapshot {
  String state = "idle";
  String message = "no update in progress";
  String version;
  String requestId;
  uint32_t downloaded = 0;
  uint32_t total = 0;
};

class OtaManager {
 public:
  void begin(RelayManager& relays);
  bool start(const String& url,
             const String& version,
             uint32_t sizeBytes,
             const String& sha256,
             const String& requestId,
             String& error);
  OtaSnapshot snapshot();
  bool restartPending() const;

 private:
  static void taskEntry(void* context);
  void run();
  void setState(const char* state, const String& message);
  void setProgress(uint32_t downloaded);
  void releaseLock();

  RelayManager* relays_ = nullptr;
  SemaphoreHandle_t mutex_ = nullptr;
  TaskHandle_t task_ = nullptr;
  volatile bool running_ = false;
  volatile bool restartPending_ = false;
  OtaSnapshot snapshot_;
  String url_;
  String sha256_;
  uint32_t expectedSize_ = 0;
};

}  // namespace powernode
