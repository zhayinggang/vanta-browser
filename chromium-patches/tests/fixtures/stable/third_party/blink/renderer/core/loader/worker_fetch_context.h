  // FetchContext implementation:
  void PrepareRequest(ResourceRequest&,
                      ResourceLoaderOptions&,
                      WebScopedVirtualTimePauser&,
                      ResourceType) override;
  void AddAdditionalRequestHeaders(ResourceRequest&) override;
  void FillInitiatorInfo(FetchInitiatorInfo& initiator_info) override;
  void AddResourceTiming(mojom::blink::ResourceTimingInfoPtr,
                         const AtomicString& initiator_type) override;
  void ModifyRequestForMixedContentUpgrade(ResourceRequest&) override;
  void PopulateResourceRequestBeforeCacheAccess(
      const ResourceLoaderOptions& options,
