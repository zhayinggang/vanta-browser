#include <cassert>
#include "vanta/auth_strip/account_host.h"
#include "vanta/fingerprint_engine/profile_config.h"
#include "vanta/bookmark_sync/remote_apply_scope.h"

int main() {
  const vanta::ProfileConfig config{"test-profile", 1, "{}"};
  assert(config.schema_version == 1);
  vanta::RemoteApplyState model, other;
  assert(!model.is_applying_remote_update());
  {
    vanta::RemoteApplyScope outer(model);
    { vanta::RemoteApplyScope inner(model); }
    assert(model.is_applying_remote_update());
    assert(!other.is_applying_remote_update());
  }
  assert(!model.is_applying_remote_update());
}
