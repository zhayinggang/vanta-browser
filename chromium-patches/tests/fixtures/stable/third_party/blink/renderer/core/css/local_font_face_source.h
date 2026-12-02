
  void BeginLoadIfNeeded() override;

  void Trace(Visitor* visitor) const override;

  void NotifyFontUniqueNameLookupReady();

 protected:
  const SimpleFontData* CreateLoadingFallbackFontData(const FontDescription&);

 private:
  const SimpleFontData* CreateFontData(
