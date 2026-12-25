package {{APPLICATION_ID}};

import android.content.Intent;
import android.content.pm.ApplicationInfo;
import java.util.ArrayList;
import java.util.List;

public class MainActivity extends org.libsdl.app.SDLActivity {
    @Override
    protected String[] getLibraries() {
        return new String[] { "SDL3", "game" };
    }

    @Override
    protected String[] getArguments() {
        List<String> args = new ArrayList<>();
        ApplicationInfo info = getApplicationInfo();
        args.add(info.sourceDir);
        args.add(getFilesDir().getAbsolutePath());
        args.add(getCacheDir().getAbsolutePath());
        args.add("LANG=" + java.util.Locale.getDefault().toLanguageTag());
        Intent intent = getIntent();
        if (intent != null && (info.flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            String env = intent.getStringExtra("env");
            if (env != null && !env.isEmpty()) {
                for (String entry : env.split(";")) {
                    if (entry.indexOf('=') > 0) {
                        args.add(entry);
                    }
                }
            }
        }
        return args.toArray(new String[0]);
    }
}
