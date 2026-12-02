#include "base/feature_list.h"
#include "base/functional/bind.h"
#include "base/functional/callback_helpers.h"
#include "base/task/single_thread_task_runner.h"
#include "base/time/time.h"
#include "chrome/browser/profiles/profile.h"
#include "chrome/browser/profiles/profile_avatar_icon_util.h"
#include "chrome/browser/ui/browser_element_identifiers.h"
#include "chrome/browser/ui/browser_window/public/browser_window_interface.h"
#include "chrome/browser/ui/color/chrome_color_id.h"
#include "chrome/browser/ui/layout_constants.h"
#include "chrome/browser/ui/profiles/profile_colors_util.h"
#include "chrome/browser/ui/ui_features.h"

namespace {

constexpr int kChromeRefreshImageLabelPadding = 6;

// Value used to enlarge the AvatarIcon to accommodate for DIP scaling.
constexpr int kAvatarIconEnlargement = 1;

}  // namespace

AvatarToolbarButton::AvatarToolbarButton(BrowserWindowInterface* browser)
    : ToolbarButton(base::BindRepeating(&AvatarToolbarButton::ButtonPressed,
                                        base::Unretained(this),
                                        /*is_source_accelerator=*/false)),
      state_manager_(*this, browser),
      slide_animation_(this) {
  state_manager_.InitializeStates();
#if BUILDFLAG(IS_CHROMEOS)
  // On CrOS this button should only show as badging for Incognito, Guest and
  // captivie portal signin. It's only enabled for non captive portal Incognito
  // where a menu is available for closing all Incognito windows.
  Profile* profile = browser->GetProfile();

  auto* image = views::AsViewClass<views::ImageView>(image_container_view());
  CHECK(image);
  image->SetHorizontalAlignment(views::ImageView::Alignment::kLeading);
  image->SetVerticalAlignment(views::ImageView::Alignment::kLeading);
  gfx::Size image_size = image->GetImage().size();
  image_size.Enlarge(kAvatarIconEnlargement, kAvatarIconEnlargement);
  image->SetSize(image_size);
}

void AvatarToolbarButton::AnimateTextChange(
    StateProvider* state_provider,
    const ui::ColorProvider* color_provider) {
  const std::u16string new_text = state_provider->GetText();

        ink_drop_host->AddHighlightedChangedCallback(base::BindRepeating(
            &AvatarToolbarButton::OnInkDropHighlightedChanged,
            base::Unretained(this)));
  }
}

void AvatarToolbarButton::ButtonPressed(bool is_source_accelerator) {
  // The Views toolbar pops the button out once the profile menu is shown (see
  // ToolbarController's PopOutHandler), so no token is needed.
  state_manager_.HandleButtonPressed(is_source_accelerator,
                                     /*keep_anchor_visible=*/{});
}
