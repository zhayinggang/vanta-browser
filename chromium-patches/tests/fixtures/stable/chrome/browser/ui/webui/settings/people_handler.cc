#include "base/notimplemented.h"
#include "base/notreached.h"
#include "base/strings/utf_string_conversions.h"
#include "base/values.h"
#include "build/build_config.h"
#include "chrome/browser/browser_process.h"
#include "chrome/browser/enterprise/util/managed_browser_utils.h"
#include "chrome/browser/lifetime/application_lifetime.h"
#include "chrome/browser/profiles/profile.h"
#include "chrome/browser/profiles/profile_attributes_entry.h"

}
#endif  // BUILDFLAG(IS_CHROMEOS)

#if !BUILDFLAG(IS_CHROMEOS)
void PeopleHandler::HandleStartSignin(const base::ListValue& args) {
  AllowJavascript();
  CHECK_EQ(1U, args.size());
  auto access_point =
      GetAccessPoint(static_cast<ChromeSigninAccessPoint>(args[0].GetInt()));


  syncer::SyncService* service = GetSyncService();
  CHECK(IsProfileAuthNeededOrHasErrors() ||
            (service && service->HasUnrecoverableError()),
        base::NotFatalUntil::M162);
  DisplayGaiaLogin(access_point);
}
#endif  // BUILDFLAG(IS_CHROMEOS)

#if BUILDFLAG(ENABLE_DICE_SUPPORT)



  ShowSyncPassphraseDialogAndDecryptData(*browser);
}

void PeopleHandler::HandleShowAccountSettingsUI(const base::ListValue& args) {
  CHECK(syncer::IsReplaceSyncPromosWithSignInPromosEnabled());
  AllowJavascript();

  // Observe the web contents for a before unload event.
  Observe(web_ui()->GetWebContents());

  PushSyncPrefs();

  // Focus the web contents in case the location bar was focused before. This
  // makes sure that page elements for resolving sync errors can be focused.
  web_ui()->GetWebContents()->Focus();
}

void PeopleHandler::HandleSetDatatype(const base::ListValue& args) {
  CHECK(syncer::IsReplaceSyncPromosWithSignInPromosEnabled());
  AllowJavascript();
