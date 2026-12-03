// The main module: everything it uses from the SDK is imported, so each line
// checks one kind of link the rtld made (PLT calls, a data import, a callback
// passed across modules, relative relocations and state inside the SDK).
void __module_entry(void) {}

extern int sdk_magic;
void sdk_log(const char *s);
void sdk_log_num(const char *prefix, long v);
int sdk_apply(int op, int v);
int sdk_call(int (*fn)(int), int v);
int sdk_next(void);

static int triple(int x) { return 3 * x; }

void nnMain(void) {
    sdk_log("main: hello from the main module");
    sdk_log_num("main: sdk_magic = ", sdk_magic);
    sdk_log_num("main: sdk_call(triple, 13) = ", sdk_call(triple, 13));
    sdk_log_num("main: sdk_apply(1, 7) = ", sdk_apply(1, 7));
    sdk_next();
    sdk_log_num("main: sdk_next() = ", sdk_next());
}
