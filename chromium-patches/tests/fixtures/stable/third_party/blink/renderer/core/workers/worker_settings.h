// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef THIRD_PARTY_BLINK_RENDERER_CORE_WORKERS_WORKER_SETTINGS_H_
#define THIRD_PARTY_BLINK_RENDERER_CORE_WORKERS_WORKER_SETTINGS_H_

#include "third_party/blink/renderer/core/core_export.h"
#include "third_party/blink/renderer/platform/fonts/generic_font_family_settings.h"
#include "third_party/blink/renderer/platform/wtf/allocator/allocator.h"

namespace blink {


                 bool strict_mixed_content_checking,
                 bool allow_running_of_insecure_content,
                 bool strictly_block_blockable_mixed_content,
                 const GenericFontFamilySettings& generic_font_family_settings);

  static std::unique_ptr<WorkerSettings> Copy(WorkerSettings*);

  bool DisableReadingFromCanvas() const { return disable_reading_from_canvas_; }
  bool GetStrictMixedContentChecking() const {
    return strict_mixed_content_checking_;
  }
  bool GetAllowRunningOfInsecureContent() const {

  bool disable_reading_from_canvas_ = false;
  bool strict_mixed_content_checking_ = false;
  bool allow_running_of_insecure_content_ = false;
  bool strictly_block_blockable_mixed_content_ = false;

  GenericFontFamilySettings generic_font_family_settings_;
};

}  // namespace blink

#endif  // THIRD_PARTY_BLINK_RENDERER_CORE_WORKERS_WORKER_SETTINGS_H_
