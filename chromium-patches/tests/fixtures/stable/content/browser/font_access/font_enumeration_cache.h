#include "base/task/sequenced_task_runner.h"
#include "base/thread_annotations.h"
#include "base/threading/sequence_bound.h"
#include "base/types/pass_key.h"
#include "content/common/content_export.h"
#include "third_party/blink/public/common/font_access/font_enumeration_table.pb.h"
#include "third_party/blink/public/mojom/font_access/font_access.mojom.h"

namespace content {

class FontEnumerationDataSource;



  FontEnumerationCache(const FontEnumerationCache&) = delete;
  FontEnumerationCache& operator=(const FontEnumerationCache&) = delete;
  ~FontEnumerationCache();

  FontEnumerationData GetFontEnumerationData();

 private:
  // Build the cache given a properly formed enumeration cache table.
  void BuildEnumerationCache(blink::FontEnumerationTable& table);

  SEQUENCE_CHECKER(sequence_checker_);

  // Guaranteed to be non-null.

  const std::optional<base::i18n::LanguageTag> locale_override_;

  bool initialized_ GUARDED_BY_CONTEXT(sequence_checker_) = false;

  // Valid only if `initialized_` is true.
  FontEnumerationData data_ GUARDED_BY_CONTEXT(sequence_checker_);
};

}  // namespace content

#endif  // CONTENT_BROWSER_FONT_ACCESS_FONT_ENUMERATION_CACHE_H_
