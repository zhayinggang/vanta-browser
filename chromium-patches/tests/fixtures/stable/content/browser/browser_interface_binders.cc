  // If WebRTC is blocked by the document's Connection Allowlist, bind a no-op
  // P2PSocketManager so that no sockets are ever created, while still letting
  // the renderer fail gracefully (see NoOpP2PSocketManager). It is possible
  // that a renderer which does not allow WebRTC could still reach this
  // interface. TODO(crbug.com/571239543): Disable all WebRTC connections on the
  // renderer side.
  if (!IsWebRTCAllowedByConnectionAllowlist(frame)) {
    NoOpP2PSocketManager::Create(std::move(receiver));
    return;
  }

  static_cast<RenderProcessHostImpl*>(frame->GetProcess())
      ->BindP2PSocketManager(
