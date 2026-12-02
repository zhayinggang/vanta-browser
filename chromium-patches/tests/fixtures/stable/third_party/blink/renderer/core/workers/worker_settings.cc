  new_settings->allow_running_of_insecure_content_ =
      old_settings->allow_running_of_insecure_content_;
  new_settings->strictly_block_blockable_mixed_content_ =
      old_settings->strictly_block_blockable_mixed_content_;
  new_settings->generic_font_family_settings_ =
      old_settings->generic_font_family_settings_;
  return new_settings;
}

void WorkerSettings::CopyFlagValuesFromSettings(Settings* settings) {
  disable_reading_from_canvas_ = settings->GetDisableReadingFromCanvas();
  strict_mixed_content_checking_ = settings->GetStrictMixedContentChecking();
