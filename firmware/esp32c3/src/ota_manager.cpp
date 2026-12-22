#include "ota_manager.h"

#include "node_config.h"

#include <HTTPClient.h>
#include <Update.h>
#include <WiFi.h>
#include <WiFiClient.h>
#include <esp_task_wdt.h>
#include <mbedtls/sha256.h>

namespace powernode {

namespace {

String digestHex(const uint8_t digest[32]) {
  static const char* kHex = "0123456789abcdef";
  String output;
  output.reserve(64);
  for (size_t i = 0; i < 32; ++i) {
    output += kHex[(digest[i] >> 4) & 0x0f];
    output += kHex[digest[i] & 0x0f];
  }
  return output;
}

bool validHexSha256(const String& value) {
  if (value.length() != 64) {
    return false;
  }
  for (size_t i = 0; i < value.length(); ++i) {
    const char ch = value[i];
    const bool digit = ch >= '0' && ch <= '9';
    const bool lower = ch >= 'a' && ch <= 'f';
    if (!digit && !lower) {
      return false;
    }
  }
  return true;
}

}  // namespace

void OtaManager::begin(RelayManager& relays) {
  relays_ = &relays;
  if (mutex_ == nullptr) {
    mutex_ = xSemaphoreCreateMutex();
  }
}

OtaSnapshot OtaManager::snapshot() {
  OtaSnapshot result;
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return result;
  }
  result = snapshot_;
  xSemaphoreGive(mutex_);
  return result;
}

bool OtaManager::restartPending() const {
  return restartPending_;
}

void OtaManager::setState(const char* state, const String& message) {
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return;
  }
  snapshot_.state = state;
  snapshot_.message = message;
  xSemaphoreGive(mutex_);
}

void OtaManager::setProgress(uint32_t downloaded) {
  if (mutex_ == nullptr ||
      xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    return;
  }
  snapshot_.downloaded = downloaded;
  xSemaphoreGive(mutex_);
}

void OtaManager::releaseLock() {
  if (relays_ != nullptr) {
    relays_->setOtaLocked(false);
  }
}

bool OtaManager::start(const String& url,
                       const String& version,
                       uint32_t sizeBytes,
                       const String& sha256,
                       const String& requestId,
                       String& error) {
  error = "";
  if (mutex_ == nullptr || relays_ == nullptr) {
    error = "OTA manager is not initialized";
    return false;
  }
  if (running_ || restartPending_) {
    error = "another OTA operation is already active";
    return false;
  }
  if (sizeBytes < kOtaMinImageBytes || sizeBytes > kOtaMaxImageBytes) {
    error = "firmware size is outside the supported OTA slot range";
    return false;
  }
  if (!validHexSha256(sha256)) {
    error = "sha256 must be 64 lowercase hexadecimal characters";
    return false;
  }
  if (url.length() == 0 || url.length() > 512 ||
      (!url.startsWith("http://") && !url.startsWith("https://"))) {
    error = "OTA URL must be an HTTP or HTTPS URL";
    return false;
  }
  if (relays_->anyBusy()) {
    error = "relay pulse is active; retry OTA after it completes";
    return false;
  }

  url_ = url;
  sha256_ = sha256;
  expectedSize_ = sizeBytes;
  if (xSemaphoreTake(mutex_, portMAX_DELAY) != pdTRUE) {
    error = "unable to lock OTA state";
    return false;
  }
  snapshot_.state = "downloading";
  snapshot_.message = "OTA download scheduled";
  snapshot_.version = version;
  snapshot_.requestId = requestId;
  snapshot_.downloaded = 0;
  snapshot_.total = sizeBytes;
  xSemaphoreGive(mutex_);
  restartPending_ = false;
  running_ = true;
  relays_->setOtaLocked(true);

  const BaseType_t created =
      xTaskCreate(taskEntry, "ota", 8192, this, 3, &task_);
  if (created != pdPASS) {
    running_ = false;
    releaseLock();
    setState("failed", "unable to create OTA task");
    error = "unable to create OTA task";
    return false;
  }
  return true;
}

void OtaManager::taskEntry(void* context) {
  OtaManager* manager = static_cast<OtaManager*>(context);
  if (manager != nullptr) {
    manager->run();
  }
  vTaskDelete(nullptr);
}

void OtaManager::run() {
  esp_task_wdt_add(nullptr);
  esp_task_wdt_reset();
  setState("downloading", "connecting to firmware server");

  WiFiClient client;
  HTTPClient http;
  http.setConnectTimeout(8000);
  http.setTimeout(15000);
  http.setFollowRedirects(HTTPC_STRICT_FOLLOW_REDIRECTS);
  if (!http.begin(client, url_)) {
    setState("failed", "unable to initialize HTTP download");
    running_ = false;
    releaseLock();
    esp_task_wdt_delete(nullptr);
    return;
  }
  const int status = http.GET();
  if (status != HTTP_CODE_OK) {
    const String message = String("firmware download returned HTTP ") + status;
    http.end();
    setState("failed", message);
    running_ = false;
    releaseLock();
    esp_task_wdt_delete(nullptr);
    return;
  }
  const int remoteLength = http.getSize();
  if (remoteLength >= 0 &&
      static_cast<uint32_t>(remoteLength) != expectedSize_) {
    http.end();
    setState("failed", "firmware Content-Length does not match request");
    running_ = false;
    releaseLock();
    esp_task_wdt_delete(nullptr);
    return;
  }

  WiFiClient* stream = http.getStreamPtr();
  if (stream == nullptr) {
    http.end();
    setState("failed", "firmware response stream is unavailable");
    running_ = false;
    releaseLock();
    esp_task_wdt_delete(nullptr);
    return;
  }

  esp_task_wdt_reset();
  if (!Update.begin(expectedSize_, U_FLASH)) {
    const String message =
        String("Update.begin failed: ") + Update.errorString();
    http.end();
    setState("failed", message);
    running_ = false;
    releaseLock();
    esp_task_wdt_delete(nullptr);
    return;
  }

  mbedtls_sha256_context shaContext;
  mbedtls_sha256_init(&shaContext);
  mbedtls_sha256_starts_ret(&shaContext, 0);

  uint8_t buffer[2048];
  uint32_t downloaded = 0;
  bool writeFailed = false;
  String failureMessage;
  const uint32_t startedMs = millis();
  while (downloaded < expectedSize_) {
    esp_task_wdt_reset();
    const size_t remaining = expectedSize_ - downloaded;
    const size_t wanted =
        remaining < sizeof(buffer) ? remaining : sizeof(buffer);
    const int available = stream->available();
    if (available <= 0) {
      if (!http.connected() && available <= 0) {
        writeFailed = true;
        failureMessage = "firmware stream ended before the expected size";
        break;
      }
      if (millis() - startedMs > 120000UL) {
        writeFailed = true;
        failureMessage = "firmware download timed out";
        break;
      }
      delay(5);
      continue;
    }
    const size_t chunk =
        static_cast<size_t>(available) < wanted
            ? static_cast<size_t>(available)
            : wanted;
    const int read = stream->readBytes(buffer, chunk);
    if (read <= 0) {
      delay(5);
      continue;
    }
    const size_t written = Update.write(buffer, static_cast<size_t>(read));
    if (written != static_cast<size_t>(read)) {
      writeFailed = true;
      failureMessage = String("flash write failed: ") + Update.errorString();
      break;
    }
    mbedtls_sha256_update_ret(
        &shaContext, buffer, static_cast<size_t>(read));
    downloaded += static_cast<uint32_t>(read);
    setProgress(downloaded);
  }
  http.end();

  uint8_t digest[32] = {};
  mbedtls_sha256_finish_ret(&shaContext, digest);
  mbedtls_sha256_free(&shaContext);

  if (writeFailed) {
    Update.abort();
    setState("failed", failureMessage);
  } else if (downloaded != expectedSize_) {
    Update.abort();
    setState("failed", "firmware download size mismatch");
  } else if (digestHex(digest) != sha256_) {
    Update.abort();
    setState("failed", "firmware SHA-256 verification failed");
  } else {
    setState("verifying", "verifying firmware image");
    esp_task_wdt_reset();
    if (!Update.end(false)) {
      const String message =
          String("finalize OTA failed: ") + Update.errorString();
      Update.abort();
      setState("failed", message);
    } else {
      setState("success", "firmware verified; node will restart");
      restartPending_ = true;
    }
  }

  running_ = false;
  if (!restartPending_) {
    releaseLock();
  }
  esp_task_wdt_delete(nullptr);
}

}  // namespace powernode
