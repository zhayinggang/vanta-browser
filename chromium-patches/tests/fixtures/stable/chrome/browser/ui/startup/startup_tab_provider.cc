StartupTabs StartupTabProviderImpl::GetDistributionFirstRunTabs(
    StartupBrowserCreator* browser_creator) const {
  if (!browser_creator) {
    return StartupTabs();
  }
  StartupTabs tabs = GetInitialPrefsTabsForState(
      first_run::IsChromeFirstRun(), browser_creator->first_run_tabs_);
  browser_creator->first_run_tabs_.clear();
  return tabs;
}

    const bool was_stripped = startup::StripGoogleChromeScheme(arg);
    if (!was_stripped || !arg.empty()) {
      const base::FilePath arg_path(arg);
      GURL url(arg_path.MaybeAsASCII());

      // This call can (in rare circumstances) block the UI thread.
      // FixupRelativeFile may access to current working directory, which is a
      // blocking API. http://crbug.com/40466600
      // http://crbug.com/40364501: Only use URLFixerUpper if we don't have a
      // valid URL, otherwise we will look in the current directory for a file
