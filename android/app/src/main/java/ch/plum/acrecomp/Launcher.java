package ch.plum.acrecomp;
import java.io.File;
import android.app.Activity;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

/**
 * The start screen: game data status and import, settings, play. Built in code (localized
 * via res/values* strings.xml), usable with touch, a mouse and the gamepad (D-pad moves the
 * focus, A selects, B goes back).
 */
final class Launcher {
    interface Actions {
        void play();
        void importFolder();
        void importZip();
        void cancelImport();
        void importTurnipZip();
        void clearTurnip();
        void onLanguageChanged(String lang);
        void clearJitCache();
        String jitCacheInfo();
        void copyLog();
        void saveLogToFolder();
        void quit();
    }

    static final int ACCENT = Color.rgb(255, 196, 0), ACCENT2 = Color.rgb(0, 200, 255);
    static final int TEXT = Color.rgb(236, 240, 246), DIM = Color.rgb(150, 160, 178);

    final View root;
    private final Activity a;
    private final Actions act;
    private final SharedPreferences prefs;
    private final LinearLayout panel;
    private final TextView subView, verView, statusTitle, statusText;
    private final String versionName;
    private final ProgressBar bar;
    private boolean ready, importing;
    private String page = "main";

    Launcher(Activity a, SharedPreferences prefs, Actions act) {
        this.a = a; this.prefs = prefs; this.act = act;
        FrameLayout fl = new FrameLayout(a);
        fl.addView(new Backdrop(a), new FrameLayout.LayoutParams(-1, -1));

        LinearLayout row = new LinearLayout(a);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setPadding(dp(56), dp(40), dp(56), dp(36));

        // left: title
        LinearLayout left = new LinearLayout(a);
        left.setOrientation(LinearLayout.VERTICAL);
        left.setGravity(Gravity.CENTER_VERTICAL);
        TextView t1 = text("AC", 54, TEXT, true);
        t1.setTypeface(Typeface.create(Typeface.DEFAULT_BOLD, Typeface.BOLD_ITALIC));
        t1.setLetterSpacing(0.02f);
        TextView t2 = text("RECOMP", 54, ACCENT, true);
        t2.setTypeface(Typeface.create(Typeface.DEFAULT_BOLD, Typeface.BOLD_ITALIC));
        t2.setPadding(0, dp(-14), 0, 0);
        subView = text(S.t(MainActivity.nativeIsLazyJit() ? R.string.app_subtitle_lazy : R.string.app_subtitle), 16, DIM, false);
        subView.setPadding(dp(2), dp(10), 0, 0);
        String ver = "";
        try { ver = a.getPackageManager().getPackageInfo(a.getPackageName(), 0).versionName; } catch (Exception ignored) { }
        versionName = MainActivity.nativeIsLazyJit() ? ver + " · Lazy JIT" : ver;
        verView = text(S.f(R.string.version, versionName), 13, Color.argb(160, 150, 160, 178), false);
        verView.setPadding(dp(2), dp(4), 0, 0);
        left.addView(t1); left.addView(t2); left.addView(subView); left.addView(verView);
        left.setPadding(0, 0, dp(28), 0);
        // the title stays on one line: on narrow screens both words shrink together
        t1.setMaxLines(1); t2.setMaxLines(1);
        t1.addOnLayoutChangeListener((view, l, t, r, b, ol, ot, or, ob) -> {
            int avail = (r - l) - t1.getPaddingLeft() - t1.getPaddingRight();
            if (avail <= 0 || r - l == or - ol) return;
            android.graphics.Paint pt = new android.graphics.Paint(t1.getPaint());
            float full = 54 * a.getResources().getDisplayMetrics().scaledDensity;
            pt.setTextSize(full);
            float w = pt.measureText("RECOMP") * 1.06f;          // the longer word, italic overhang
            float size = w > avail ? full * avail / w : full;
            int gap = -Math.round(dp(14) * size / full);        // the tight line gap shrinks with the words
            t1.post(() -> { t1.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, size); t2.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, size); t2.setPadding(0, gap, 0, 0); });
        });
        row.addView(left, new LinearLayout.LayoutParams(0, -1, 1f));

        // right: status card + menu
        LinearLayout right = new LinearLayout(a);
        right.setOrientation(LinearLayout.VERTICAL);
        right.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout card = new LinearLayout(a);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setPadding(dp(20), dp(16), dp(20), dp(16));
        card.setBackground(round(Color.argb(150, 18, 22, 32), dp(14), Color.argb(60, 255, 255, 255)));
        statusTitle = text("", 15, TEXT, true);
        statusText = text("", 13, DIM, false);
        statusText.setPadding(0, dp(4), 0, 0);
        bar = new ProgressBar(a, null, android.R.attr.progressBarStyleHorizontal);
        bar.setMax(1000);
        bar.setVisibility(View.GONE);
        bar.setProgressTintList(android.content.res.ColorStateList.valueOf(ACCENT));
        card.addView(statusTitle); card.addView(statusText);
        card.addView(bar, new LinearLayout.LayoutParams(-1, dp(10)));
        right.addView(card, new LinearLayout.LayoutParams(-1, -2));
        panel = new LinearLayout(a);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(0, dp(14), 0, dp(4));
        android.widget.ScrollView sv = new android.widget.ScrollView(a);
        sv.setVerticalScrollBarEnabled(false);
        sv.setFillViewport(false);
        sv.addView(panel, new android.widget.FrameLayout.LayoutParams(-1, -2));
        right.addView(sv, new LinearLayout.LayoutParams(-1, 0, 1f));
        row.addView(right, new LinearLayout.LayoutParams(dp(460), -1));

        fl.addView(row, new FrameLayout.LayoutParams(-1, -1));
        root = fl;
    }

    /** Re-reads localized texts after the user changes the language in Settings. */
    void refreshTexts() {
        subView.setText(S.t(MainActivity.nativeIsLazyJit() ? R.string.app_subtitle_lazy : R.string.app_subtitle));
        verView.setText(S.f(R.string.version, versionName));
        if (!importing) {
            statusTitle.setText(S.t(ready ? R.string.status_ready : R.string.status_none));
        }
        refreshPage();
    }

    // ------------------------------------------------------------------ state
    void setReady(boolean ready, String detail) {
        this.ready = ready;
        if (importing) return;
        statusTitle.setText(S.t(ready ? R.string.status_ready : R.string.status_none));
        statusTitle.setTextColor(ready ? Color.rgb(120, 230, 140) : ACCENT);
        statusText.setText(detail);
        bar.setVisibility(View.GONE);
        if (page.equals("main")) showMain();
    }

    void importStarted() {
        importing = true;
        statusTitle.setText(S.t(R.string.status_importing));
        statusTitle.setTextColor(ACCENT);
        statusText.setText(S.t(R.string.status_counting));
        bar.setVisibility(View.VISIBLE); bar.setProgress(0);
        page = "import-run";
        panel.removeAllViews();
        View c = button(S.t(R.string.btn_cancel), false, x -> act.cancelImport());
        panel.addView(c);
        c.requestFocus();
    }

    void importProgress(String file, long done, long total, long bps) {
        if (total > 0) bar.setProgress((int) (1000.0 * done / total));
        String eta = "";
        if (bps > 0 && total > done) {
            long s = (total - done) / bps;
            eta = S.f(R.string.import_eta, s / 60, s % 60);
        }
        statusText.setText(S.f(R.string.import_progress,
                done / 1e9, total / 1e9, bps / 1e6, eta, file));
    }

    void importFinished(boolean ok, String msg) {
        importing = false;
        bar.setVisibility(View.GONE);
        statusTitle.setText(S.t(ok ? R.string.status_ready : R.string.status_import_failed));
        statusTitle.setTextColor(ok ? Color.rgb(120, 230, 140) : Color.rgb(255, 110, 90));
        statusText.setText(msg);
        ready = ok || ready;
        showMain();
    }

    /** Gamepad B / Back: one page up; true when handled. */
    boolean back() {
        if (importing) return true;
        if (!page.equals("main")) { showMain(); return true; }
        return false;
    }

    private void leave() { }

    // ------------------------------------------------------------------ pages
    void showMain() {
        leave();
        page = "main";
        panel.removeAllViews();
        View play = button(S.t(R.string.btn_play), true, x -> {
            if (ready) {
                File extDir = a.getExternalFilesDir(null);
                if (extDir != null) configureGameIni(extDir);
                act.play();
            }
        });
        play.setEnabled(ready);
        play.setAlpha(ready ? 1f : 0.35f);
        panel.addView(play);
        panel.addView(button(S.t(ready ? R.string.btn_reimport : R.string.btn_import), !ready, x -> showImport()));
        panel.addView(button(S.t(R.string.btn_settings), false, x -> showSettings()));
        panel.addView(button(S.t(R.string.btn_quit), false, x -> act.quit()));
        panel.getChildAt(ready ? 0 : 1).requestFocus();
    }

    void showImport() {
        leave();
        page = "import";
        panel.removeAllViews();
        TextView info = text(S.t(R.string.import_info), 13, DIM, false);
        info.setPadding(dp(4), 0, dp(4), dp(10));
        panel.addView(info);
        View f = button(S.t(R.string.btn_pick_folder), true, x -> act.importFolder());
        panel.addView(f);
        panel.addView(button(S.t(R.string.btn_pick_zip), false, x -> act.importZip()));
        panel.addView(button(S.t(R.string.btn_back), false, x -> showMain()));
        f.requestFocus();
    }

    // settings: key, labelRes, values (stored), labelsRes (0 = custom inline labels)
    static final String[] SETTING_KEYS = { "lang", "driver", "fps", "touch", "halfres", "msaa", "enhance", "hud", "log" };
    static final int[] SETTING_LABELS = { R.string.set_lang, R.string.set_driver, R.string.set_fps, R.string.set_touch, 0, 0, 0, 0, R.string.set_log };
    static final String[] SETTING_VALS = {
            "English|German|French|Italian|Spanish",
            "auto|turnip|system",
            "30|60",
            "auto|on|off",
            "100s|50s|0",
            "0|2|4|8",
            "1|0",
            "1|0",
            "0|1",
    };
    static final int[] SETTING_VAL_LABELS = { 0, R.string.set_driver_vals, R.string.set_fps_vals, R.string.set_touch_vals, 0, 0, 0, 0, R.string.set_log_vals };

    static final String[] LANG_NAMES = { "English", "Deutsch", "Français", "Italiano", "Español" };

    static String get(SharedPreferences p, String key) {
        if (key.equals("lang") && !p.contains("lang")) return S.defaultLang();
        for (int i = 0; i < SETTING_KEYS.length; i++)
            if (SETTING_KEYS[i].equals(key)) return p.getString(key, SETTING_VALS[i].split("\\|")[0]);
        return "";
    }

    /** Shows the current page again (after a dialog or language change). */
    void refreshPage() {
        switch (page) {
            case "settings": showSettings(); break;
            case "import": showImport(); break;
            default: showMain();
        }
    }

    void applyAutoPreset() {
        String gpu = android.opengl.GLES20.glGetString(android.opengl.GLES20.GL_RENDERER);
        if (gpu == null) gpu = android.os.Build.HARDWARE + " " + android.os.Build.SOC_MODEL;
        String g = gpu.toLowerCase(java.util.Locale.US);

        android.app.ActivityManager am = (android.app.ActivityManager) a.getSystemService(android.content.Context.ACTIVITY_SERVICE);
        android.app.ActivityManager.MemoryInfo mi = new android.app.ActivityManager.MemoryInfo();
        if (am != null) am.getMemoryInfo(mi);
        long ramGb = mi.totalMem / (1024L * 1024L * 1024L);

        boolean flagship = g.contains("adreno (tm) 8") || g.contains("adreno (tm) 75") || g.contains("adreno (tm) 74")
                || g.contains("adreno (tm) 73") || g.contains("immortalis") || g.contains("g720") || g.contains("g715")
                || g.contains("xclipse 94") || g.contains("xclipse 92");
        boolean midrange = g.contains("adreno (tm) 7") || g.contains("adreno (tm) 66") || g.contains("adreno (tm) 65")
                || g.contains("g78") || g.contains("g615") || g.contains("g610");

        String resVal, msaaVal, fpsVal, tier;
        if (flagship && ramGb >= 7) {
            resVal = "100s"; msaaVal = "2"; fpsVal = "60"; tier = "Flagship";
        } else if ((flagship || midrange) && ramGb >= 5) {
            resVal = "50s"; msaaVal = "2"; fpsVal = "60"; tier = "High";
        } else {
            resVal = "50s"; msaaVal = "0"; fpsVal = "30"; tier = "Balanced";
        }

        prefs.edit()
                .putString("halfres", resVal)
                .putString("msaa", msaaVal)
                .putString("fps", fpsVal)
                .putString("enhance", "1")
                .apply();
        setStatusNotice("Applied " + tier + " preset (" + (resVal.equals("100s") ? "100% SGSR" : "50% SGSR") + ", MSAA " + (msaaVal.equals("0") ? "Off" : msaaVal + "x") + ", " + fpsVal + " FPS)");
    }

    void showSettings() {
        leave();
        page = "settings";
        panel.removeAllViews();
        View first = null;
        panel.addView(button("Auto-Configure for This Device", true, x -> {
            applyAutoPreset();
            showSettings();
        }));
        for (int idx = 0; idx < SETTING_KEYS.length; idx++) {
            final String key = SETTING_KEYS[idx];
            final int labelRes = SETTING_LABELS[idx];
            final String[] vals = SETTING_VALS[idx].split("\\|");
            final String[] labels = key.equals("halfres") ? new String[] { "100% (SGSR)", "50% (SGSR)", "100% Native" }
                    : key.equals("msaa") ? new String[] { "Off", "2x", "4x", "8x" }
                    : (key.equals("enhance") || key.equals("hud")) ? new String[] { "On", "Off" }
                    : (SETTING_VAL_LABELS[idx] == 0 ? LANG_NAMES : S.list(SETTING_VAL_LABELS[idx]));
            final String titleText = key.equals("halfres") ? "Resolution"
                    : key.equals("msaa") ? "Anti-Aliasing (MSAA)"
                    : key.equals("enhance") ? "HDR & Clarity"
                    : key.equals("hud") ? "Performance HUD"
                    : S.t(labelRes);
            TextView b = (TextView) button("", false, null);
            Runnable refresh = () -> {
                String cur = get(prefs, key);
                int i = 0; for (int k = 0; k < vals.length; k++) if (vals[k].equals(cur)) i = k;
                b.setText(S.f(R.string.setting_line, titleText, labels[i]));
            };
            refresh.run();
            b.setOnClickListener(x -> {
                String cur = get(prefs, key);
                int i = 0; for (int k = 0; k < vals.length; k++) if (vals[k].equals(cur)) i = k;
                String next = vals[(i + 1) % vals.length];
                prefs.edit().putString(key, next).apply();
                if (key.equals("lang")) act.onLanguageChanged(next);
                else refresh.run();
            });
            panel.addView(b);
            if (first == null) first = b;
        }
        if (MainActivity.nativeIsLazyJit()) {
            String info = act.jitCacheInfo();
            String label = info != null && !info.isEmpty()
                    ? S.f(R.string.btn_clear_jit_size, info)
                    : S.t(R.string.btn_clear_jit);
            panel.addView(button(label, false, x -> { act.clearJitCache(); showSettings(); }));
        }

        // Turnip import
        String turnipName = prefs.getString("turnip_name", "");
        String turnipLabel = turnipName.isEmpty()
                ? "GPU Driver: System (Default)"
                : "GPU Driver: " + turnipName;
        panel.addView(button(turnipLabel, false, x -> act.importTurnipZip()));
        if (!turnipName.isEmpty()) {
            panel.addView(button("Reset GPU Driver to System", false, x -> {
                act.clearTurnip();
                showSettings();
            }));
        }

        panel.addView(button(S.t(R.string.btn_copy_log), false, x -> act.copyLog()));
        panel.addView(button("Save Log to Folder…", false, x -> act.saveLogToFolder()));
        TextView note = text(S.t(R.string.settings_note), 12, DIM, false);
        note.setPadding(dp(4), dp(6), dp(4), dp(6));
        panel.addView(note);
        panel.addView(button(S.t(R.string.btn_back), false, x -> showMain()));
        if (first != null) first.requestFocus();
    }

    void setStatusNotice(String msg) {
        statusText.setText(msg);
    }

    // ------------------------------------------------------------------ widgets
    private View button(String label, boolean primary, View.OnClickListener l) {
        TextView b = text(label, primary ? 19 : 15, TEXT, true);
        b.setTypeface(Typeface.create(Typeface.DEFAULT_BOLD, primary ? Typeface.BOLD_ITALIC : Typeface.BOLD));
        b.setLetterSpacing(0.04f);
        b.setPadding(dp(20), dp(primary ? 16 : 12), dp(20), dp(primary ? 16 : 12));
        b.setFocusable(true); b.setClickable(true);
        StateListDrawable sl = new StateListDrawable();
        GradientDrawable on = round(ACCENT, dp(10), 0);
        sl.addState(new int[] { android.R.attr.state_focused }, on);
        sl.addState(new int[] { android.R.attr.state_pressed }, on);
        sl.addState(new int[] {}, round(primary ? Color.argb(70, 255, 196, 0) : Color.argb(38, 255, 255, 255), dp(10), 0));
        b.setBackground(sl);
        b.setOnFocusChangeListener((v, f) -> {
            ((TextView) v).setTextColor(f ? Color.rgb(16, 18, 24) : TEXT);
            v.animate().scaleX(f ? 1.02f : 1f).scaleY(f ? 1.02f : 1f).setDuration(120).start();
        });
        if (l != null) b.setOnClickListener(l);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        lp.topMargin = dp(8);
        b.setLayoutParams(lp);
        return b;
    }

    private TextView text(String s, float sp, int color, boolean bold) {
        TextView t = new TextView(a);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTextColor(color);
        if (bold) t.setTypeface(Typeface.DEFAULT_BOLD);
        return t;
    }

    private GradientDrawable round(int fill, int radius, int stroke) {
        GradientDrawable g = new GradientDrawable();
        g.setColor(fill);
        g.setCornerRadius(radius);
        if (stroke != 0) g.setStroke(dp(1), stroke);
        return g;
    }

    private int dp(float v) { return Math.round(v * a.getResources().getDisplayMetrics().density); }

    /** Dark gradient with two diagonal accent stripes. */
    private static final class Backdrop extends View {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Path path = new Path();
        Backdrop(Activity a) { super(a); }
        @Override protected void onDraw(Canvas c) {
            int w = getWidth(), h = getHeight();
            p.setShader(new LinearGradient(0, 0, w, h, Color.rgb(14, 20, 34), Color.rgb(4, 6, 10), Shader.TileMode.CLAMP));
            c.drawRect(0, 0, w, h, p);
            p.setShader(new LinearGradient(0, h, w * 0.6f, 0, Color.argb(90, 255, 196, 0), Color.argb(0, 255, 196, 0), Shader.TileMode.CLAMP));
            path.reset();
            path.moveTo(w * 0.05f, h); path.lineTo(w * 0.17f, h); path.lineTo(w * 0.62f, 0); path.lineTo(w * 0.50f, 0); path.close();
            c.drawPath(path, p);
            p.setShader(new LinearGradient(0, h, w * 0.7f, 0, Color.argb(70, 0, 200, 255), Color.argb(0, 0, 200, 255), Shader.TileMode.CLAMP));
            path.reset();
            path.moveTo(w * 0.19f, h); path.lineTo(w * 0.22f, h); path.lineTo(w * 0.67f, 0); path.lineTo(w * 0.64f, 0); path.close();
            c.drawPath(path, p);
            p.setShader(null);
        }
    }

    static void configureGameIni(File root) {
        File[] candidates = {
            new File(root, "user/AppData/Roaming/Ubisoft/Assassin's Creed/Assassin.ini"),
            new File(root, "user/Users/Player/AppData/Roaming/Ubisoft/Assassin's Creed/Assassin.ini"),
            new File(root, "AppData/Roaming/Ubisoft/Assassin's Creed/Assassin.ini")
        };
        for (File ini : candidates) {
            try {
                File parent = ini.getParentFile();
                if (parent != null && !parent.exists()) parent.mkdirs();

                String content = "";
                if (ini.exists()) {
                    byte[] raw = new byte[(int) ini.length()];
                    try (java.io.FileInputStream fis = new java.io.FileInputStream(ini)) {
                        int n = fis.read(raw);
                        if (n > 0) content = new String(raw, 0, n, "UTF-8");
                    }
                }

                content = setIniKey(content, "Graphics", "PostFX", "0");
                content = setIniKey(content, "Graphics", "Multisampling", "0");
                content = setIniKey(content, "Graphics", "VSynch", "0");

                try (java.io.FileOutputStream fos = new java.io.FileOutputStream(ini)) {
                    fos.write(content.getBytes("UTF-8"));
                }
            } catch (Exception ignored) {
            }
        }
    }

    static String setIniKey(String ini, String section, String key, String value) {
        String header = "[" + section + "]";
        String lineEntry = key + "=" + value;
        String[] lines = ini.isEmpty() ? new String[0] : ini.split("\\r?\\n");
        StringBuilder sb = new StringBuilder();
        boolean inSection = false;
        boolean sectionFound = false;
        boolean keyUpdated = false;

        for (String line : lines) {
            String trimmed = line.trim();
            if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
                if (inSection && !keyUpdated) {
                    sb.append(lineEntry).append("\r\n");
                    keyUpdated = true;
                }
                inSection = trimmed.equalsIgnoreCase(header);
                if (inSection) sectionFound = true;
                sb.append(line).append("\r\n");
            } else if (inSection && trimmed.toLowerCase().startsWith(key.toLowerCase() + "=")) {
                sb.append(lineEntry).append("\r\n");
                keyUpdated = true;
            } else {
                sb.append(line).append("\r\n");
            }
        }

        if (!sectionFound) {
            sb.append(header).append("\r\n").append(lineEntry).append("\r\n");
        } else if (inSection && !keyUpdated) {
            sb.append(lineEntry).append("\r\n");
        }
        return sb.toString();
    }

}
