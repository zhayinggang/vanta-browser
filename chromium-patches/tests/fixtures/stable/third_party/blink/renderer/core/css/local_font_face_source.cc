// Copyright 2014 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#include "third_party/blink/renderer/core/css/local_font_face_source.h"

#include "base/metrics/histogram_functions.h"
#include "build/build_config.h"
#include "third_party/blink/renderer/core/css/css_custom_font_data.h"
#include "third_party/blink/renderer/core/css/css_font_face.h"
#include "third_party/blink/renderer/core/probe/core_probes.h"
#include "third_party/blink/renderer/platform/fonts/bitmap_glyphs_block_list.h"
#include "third_party/blink/renderer/platform/fonts/font_cache.h"
#include "third_party/blink/renderer/platform/fonts/font_custom_platform_data.h"
#include "third_party/blink/renderer/platform/fonts/font_description.h"
#include "third_party/blink/renderer/platform/fonts/font_global_context.h"
#include "third_party/blink/renderer/platform/fonts/font_selector.h"
#include "third_party/blink/renderer/platform/fonts/font_unique_name_lookup.h"
#include "third_party/blink/renderer/platform/fonts/simple_font_data.h"
#include "third_party/blink/renderer/platform/heap/persistent.h"
#include "third_party/blink/renderer/platform/wtf/functional.h"

namespace blink {

LocalFontFaceSource::LocalFontFaceSource(CSSFontFace* css_font_face,
                                         FontSelector* font_selector,
                                         const String& font_name)
    : face_(css_font_face),
      font_selector_(font_selector),
      font_name_(font_name) {}

LocalFontFaceSource::~LocalFontFaceSource() {}

bool LocalFontFaceSource::IsLocalNonBlocking() const {
  FontUniqueNameLookup* unique_name_lookup =
      FontGlobalContext::Get().GetFontUniqueNameLookup();
  if (!unique_name_lookup) {
    return true;
  }
  return unique_name_lookup->IsFontUniqueNameLookupReadyForSyncLookup();
}

bool LocalFontFaceSource::IsLocalFontAvailable(
    const FontDescription& font_description) const {
  // TODO(crbug.com/1025945): Properly handle Windows prior to 10 and Android.
  bool font_available = FontCache::Get().IsPlatformFontUniqueNameMatchAvailable(
      font_description, font_name_);
  return font_available;
}


  unstyled_description.SetWeight(kNormalWeightValue);
#endif
  // We're using the FontCache here to perform local unique lookup, including
  // potentially doing GMSCore lookups for fonts available through that, mainly
  // to retrieve and get access to the SkTypeface. This may return nullptr (e.g.
  // OOM), in which case we want to exit before creating the SkTypeface.
  const SimpleFontData* unique_lookup_result = FontCache::Get().GetFontData(
      unstyled_description, font_name_, AlternateFontName::kLocalUniqueFace);
  if (!unique_lookup_result) {
    return nullptr;
  }

  sk_sp<SkTypeface> typeface(unique_lookup_result->PlatformData().TypefaceSp());



void LocalFontFaceSource::BeginLoadIfNeeded() {
  if (IsLoaded()) {
    return;
  }

  FontUniqueNameLookup* unique_name_lookup =
      FontGlobalContext::Get().GetFontUniqueNameLookup();
  DCHECK(unique_name_lookup);
  unique_name_lookup->PrepareFontUniqueNameLookup(
      BindOnce(&LocalFontFaceSource::NotifyFontUniqueNameLookupReady,
               WrapWeakPersistent(this)));
  face_->DidBeginLoad();
}

void LocalFontFaceSource::NotifyFontUniqueNameLookupReady() {
  ClearTable();

  if (face_->FontLoaded(this)) {
