
    private @Nullable JniRawPtr<NativeSelectFileDialogImpl> mNativeSelectFileDialog;
    private String mIntentAction;

    // File types may contain both file extensions and MIME types.
    private List<String> mFileTypes;

        mMimeTypes = convertToSupportedMimeTypes(mFileTypes);
    }

    /**
     * Creates and starts an intent based on the passed fileTypes and capture value.
     *

                || Intent.ACTION_CREATE_DOCUMENT.equals(mIntentAction)) {
            Intent intent = new Intent(mIntentAction);
            if (Intent.ACTION_OPEN_DOCUMENT.equals(mIntentAction)) {
                intent.setType(ALL_TYPES);
                boolean mimeTypesKnown = true;
                for (String mimeType : mMimeTypes) {

                onFileNotSelected();
                return;
            }
            ContentResolver cr = ContextUtils.getApplicationContext().getContentResolver();
            try {
                cr.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } catch (SecurityException e) {
                Log.w(TAG, "No persisted read permission for " + uri);
            }
            try {
                cr.takePersistableUriPermission(uri, Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            } catch (SecurityException e) {
                Log.w(TAG, "No persisted write permission for " + uri);
            }
            GetDisplayNameTask task =
                    new GetDisplayNameTask(
