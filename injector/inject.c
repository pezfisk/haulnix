/*
 * truckersmp-inject.exe
 *
 * Small Windows helper used by the native Linux launcher. It starts the game
 * suspended, injects the TruckersMP core DLL, and then resumes the process.
 *
 * The technique is intentionally the same one used by the official Windows
 * launcher and by truckersmp-cli (MIT). Keeping this helper separate from the
 * Rust application means the native launcher never has to run a Wine binary
 * itself: Proton runs this exe directly.
 *
 * Usage: truckersmp-inject.exe <game-dir> <mod-dir> [game options...]
 */

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

/* CreateProcessW accepts at most 32767 characters, including the terminating
 * NUL. The command-line buffer and its helpers enforce the same limit. */
#define MAX_COMMAND_LINE 32767

/* Set from TRUCKERSMP_INJECTOR_QUIET at startup. When enabled, fatal errors
 * are written to the log (and stderr) instead of opening a message box, which
 * would block a headless launch. */
static BOOL quiet_mode = FALSE;

static void write_log(const wchar_t *text);
static void write_stderr(const wchar_t *text);
static void report_failure(const wchar_t *message);
static void fail(const wchar_t *context);
static void fail_message(const wchar_t *message);
static BOOL quiet_requested(void);
static BOOL format_wide(wchar_t *buffer, size_t capacity, const wchar_t *format, ...);
static BOOL append_argument(wchar_t *buffer, size_t capacity, size_t *length,
                            const wchar_t *argument);
static void enable_debug_privilege(void);
static BOOL inject_dll(HANDLE process, const wchar_t *dll_path);

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previous, PWSTR cmdline, int show)
{
    (void)instance;
    (void)previous;
    (void)cmdline;
    (void)show;

    quiet_mode = quiet_requested();

    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (argv == NULL) {
        fail_message(L"Could not read the command line.");
        return 1;
    }
    if (argc < 3) {
        fail_message(L"Usage: truckersmp-inject.exe <game-dir> <mod-dir> [game options...]");
        LocalFree(argv);
        return 2;
    }

    /* Strip trailing separators from the two paths. */
    for (int i = 1; i <= 2; i++) {
        size_t len = wcslen(argv[i]);
        while (len > 1 && (argv[i][len - 1] == L'\\' || argv[i][len - 1] == L'/')) {
            argv[i][--len] = L'\0';
        }
    }

    wchar_t game_exe[MAX_PATH * 2];
    wchar_t dll_path[MAX_PATH * 2];
    const wchar_t *steam_app_id = NULL;

    if (!format_wide(game_exe, MAX_PATH * 2,
                     L"%ls\\bin\\win_x64\\eurotrucks2.exe", argv[1])) {
        fail_message(L"The game directory path is too long.");
        LocalFree(argv);
        return 1;
    }
    if (GetFileAttributesW(game_exe) != INVALID_FILE_ATTRIBUTES) {
        steam_app_id = L"227300";
        if (!format_wide(dll_path, MAX_PATH * 2,
                         L"%ls\\core_ets2mp.dll", argv[2])) {
            fail_message(L"The mod directory path is too long.");
            LocalFree(argv);
            return 1;
        }
    } else {
        if (!format_wide(game_exe, MAX_PATH * 2,
                         L"%ls\\bin\\win_x64\\amtrucks.exe", argv[1])) {
            fail_message(L"The game directory path is too long.");
            LocalFree(argv);
            return 1;
        }
        if (GetFileAttributesW(game_exe) != INVALID_FILE_ATTRIBUTES) {
            steam_app_id = L"270880";
            if (!format_wide(dll_path, MAX_PATH * 2,
                             L"%ls\\core_atsmp.dll", argv[2])) {
                fail_message(L"The mod directory path is too long.");
                LocalFree(argv);
                return 1;
            }
        } else {
            fail_message(
                L"Could not find bin\\win_x64\\eurotrucks2.exe or amtrucks.exe.\n\n"
                L"Make sure the Windows version of the game is installed: enable "
                L"Steam Play/Proton for the game once in Steam, then try again.");
            LocalFree(argv);
            return 1;
        }
    }

    if (GetFileAttributesW(dll_path) == INVALID_FILE_ATTRIBUTES) {
        wchar_t message[MAX_PATH * 2 + 256];
        format_wide(message, MAX_PATH * 2 + 256,
                    L"TruckersMP core DLL is missing:\n%ls\n\n"
                    L"Click \"Install / update client\" in the launcher first.",
                    dll_path);
        fail_message(message);
        LocalFree(argv);
        return 1;
    }

    /* Assemble the game command line. Every token, including the executable
     * path, goes through append_argument(), so spaces, quotes, backslashes and
     * empty arguments survive the game's own command-line parsing. */
    wchar_t command[MAX_COMMAND_LINE];
    size_t command_length = 0;
    if (!append_argument(command, MAX_COMMAND_LINE, &command_length, game_exe)) {
        fail_message(L"The game path is too long.");
        LocalFree(argv);
        return 1;
    }

    if (argc == 3) {
        if (!append_argument(command, MAX_COMMAND_LINE, &command_length, L"-nointro") ||
            !append_argument(command, MAX_COMMAND_LINE, &command_length, L"-64bit")) {
            fail_message(L"The game command line is too long.");
            LocalFree(argv);
            return 1;
        }
    } else {
        for (int i = 3; i < argc; i++) {
            if (!append_argument(command, MAX_COMMAND_LINE, &command_length,
                                 argv[i])) {
                fail_message(L"The game options are too long.");
                LocalFree(argv);
                return 1;
            }
        }
    }

    SetEnvironmentVariableW(L"SteamAppId", steam_app_id);
    SetEnvironmentVariableW(L"SteamGameId", steam_app_id);
    SetEnvironmentVariableW(L"SteamAppID", steam_app_id);

    enable_debug_privilege();

    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    ZeroMemory(&si, sizeof(si));
    ZeroMemory(&pi, sizeof(pi));
    si.cb = sizeof(si);

    if (!CreateProcessW(game_exe, command, NULL, NULL, FALSE, CREATE_SUSPENDED,
                        NULL, argv[1], &si, &pi)) {
        fail(L"CreateProcessW failed");
        LocalFree(argv);
        return 1;
    }

    if (!inject_dll(pi.hProcess, dll_path)) {
        TerminateProcess(pi.hProcess, 1);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        LocalFree(argv);
        return 1;
    }

    if (ResumeThread(pi.hThread) == (DWORD)-1) {
        fail(L"ResumeThread failed");
        TerminateProcess(pi.hProcess, 1);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        LocalFree(argv);
        return 1;
    }

    /* Stay alive for as long as the game does. Proton waits for the process it
     * started, so this also keeps the launcher's process monitoring accurate. */
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD game_exit_code = 0;
    GetExitCodeProcess(pi.hProcess, &game_exit_code);

    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    LocalFree(argv);
    return (int)game_exit_code;
}

static BOOL inject_dll(HANDLE process, const wchar_t *dll_path)
{
    SIZE_T bytes = (wcslen(dll_path) + 1) * sizeof(wchar_t);
    void *remote = VirtualAllocEx(process, NULL, bytes, MEM_COMMIT | MEM_RESERVE,
                                  PAGE_READWRITE);
    if (remote == NULL) {
        fail(L"VirtualAllocEx failed");
        return FALSE;
    }

    if (!WriteProcessMemory(process, remote, dll_path, bytes, NULL)) {
        fail(L"WriteProcessMemory failed");
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        return FALSE;
    }

    HMODULE kernel32 = GetModuleHandleW(L"kernel32.dll");
    FARPROC load_library = kernel32 ? GetProcAddress(kernel32, "LoadLibraryW") : NULL;
    if (load_library == NULL) {
        fail_message(L"Could not resolve LoadLibraryW in kernel32.dll.");
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        return FALSE;
    }

    HANDLE thread = CreateRemoteThread(process, NULL, 0,
                                       (LPTHREAD_START_ROUTINE)load_library,
                                       remote, 0, NULL);
    if (thread == NULL) {
        fail(L"CreateRemoteThread failed");
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        return FALSE;
    }

    if (WaitForSingleObject(thread, 30000) == WAIT_TIMEOUT) {
        fail_message(L"Timed out while loading the TruckersMP core DLL.");
        CloseHandle(thread);
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        return FALSE;
    }

    DWORD load_result = 0;
    if (!GetExitCodeThread(thread, &load_result) || load_result == 0) {
        wchar_t message[MAX_PATH * 2 + 512];
        format_wide(message, MAX_PATH * 2 + 512,
                    L"TruckersMP core DLL failed to load:\n%ls\n\n"
                    L"The game was stopped instead of starting without TruckersMP.\n"
                    L"Install or update the client files and try again.",
                    dll_path);
        fail_message(message);
        CloseHandle(thread);
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        return FALSE;
    }

    CloseHandle(thread);
    VirtualFreeEx(process, remote, 0, MEM_RELEASE);
    return TRUE;
}

static void enable_debug_privilege(void)
{
    HANDLE token;
    TOKEN_PRIVILEGES privileges;
    if (!OpenProcessToken(GetCurrentProcess(),
                          TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &token)) {
        return;
    }
    if (LookupPrivilegeValueW(NULL, SE_DEBUG_NAME, &privileges.Privileges[0].Luid)) {
        privileges.PrivilegeCount = 1;
        privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        AdjustTokenPrivileges(token, FALSE, &privileges,
                              sizeof(privileges), NULL, NULL);
    }
    CloseHandle(token);
}

static void fail(const wchar_t *context)
{
    DWORD error = GetLastError();
    wchar_t system_message[1024] = L"";
    FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
                   NULL, error, MAKELANGID(LANG_NEUTRAL, SUBLANG_DEFAULT),
                   system_message, 1024, NULL);

    wchar_t message[2048];
    format_wide(message, 2048, L"%ls\n\nError %lu: %ls", context,
                (unsigned long)error,
                system_message[0] ? system_message : L"(unknown error)");
    report_failure(message);
}

static void fail_message(const wchar_t *message)
{
    report_failure(message);
}

/* Report a fatal error. The log is always written; a message box is only shown
 * in the default (interactive) mode. Quiet mode writes to stderr instead, so a
 * headless launch returns an error instead of waiting for someone to dismiss a
 * dialog. */
static void report_failure(const wchar_t *message)
{
    write_log(message);
    if (quiet_mode) {
        write_stderr(message);
        return;
    }
    MessageBoxW(NULL, message, L"TruckersMP Linux Launcher", MB_ICONERROR | MB_OK);
}

static void write_log(const wchar_t *text)
{
    wchar_t temp_path[MAX_PATH];
    wchar_t log_path[MAX_PATH];
    DWORD written = 0;
    DWORD temp_length = GetTempPathW(MAX_PATH, temp_path);

    if (temp_length == 0 || temp_length >= MAX_PATH) {
        return;
    }
    if (!format_wide(log_path, MAX_PATH,
                     L"%ls\\truckersmp-linux-injector.log", temp_path)) {
        return;
    }

    HANDLE file = CreateFileW(log_path, FILE_APPEND_DATA,
                              FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                              OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        return;
    }
    WriteFile(file, text, (DWORD)(wcslen(text) * sizeof(wchar_t)), &written, NULL);
    WriteFile(file, L"\r\n", 4, &written, NULL);
    CloseHandle(file);
}

/* Write UTF-8 to stderr, which Wine/Proton forwards to the launcher's console
 * or log. There is no console in the GUI subsystem, but inherited handles still
 * work; failures are silently ignored. */
static void write_stderr(const wchar_t *text)
{
    HANDLE error_stream = GetStdHandle(STD_ERROR_HANDLE);
    if (error_stream == NULL || error_stream == INVALID_HANDLE_VALUE) {
        return;
    }

    int bytes = WideCharToMultiByte(CP_UTF8, 0, text, -1, NULL, 0, NULL, NULL);
    if (bytes <= 1) {
        return;
    }
    char *utf8 = (char *)HeapAlloc(GetProcessHeap(), 0, (SIZE_T)bytes);
    if (utf8 == NULL) {
        return;
    }
    if (WideCharToMultiByte(CP_UTF8, 0, text, -1, utf8, bytes, NULL, NULL) > 0) {
        DWORD written = 0;
        WriteFile(error_stream, utf8, (DWORD)(bytes - 1), &written, NULL);
        WriteFile(error_stream, "\r\n", 2, &written, NULL);
    }
    HeapFree(GetProcessHeap(), 0, utf8);
}

/* TRUE when TRUCKERSMP_INJECTOR_QUIET is set to a non-empty, non-false value. */
static BOOL quiet_requested(void)
{
    wchar_t value[32];
    DWORD length = GetEnvironmentVariableW(
        L"TRUCKERSMP_INJECTOR_QUIET", value,
        (DWORD)(sizeof(value) / sizeof(value[0])));
    if (length == 0) {
        return FALSE;
    }
    if (length >= sizeof(value) / sizeof(value[0])) {
        return TRUE; /* Unusually long value: treat it as enabled. */
    }
    return !(value[0] == L'\0' || wcscmp(value, L"0") == 0 ||
             _wcsicmp(value, L"false") == 0 || _wcsicmp(value, L"no") == 0 ||
             _wcsicmp(value, L"off") == 0);
}

/* Format into a fixed-size wide buffer. Unlike _snwprintf, the result is always
 * NUL-terminated and truncation is reported to the caller. */
static BOOL format_wide(wchar_t *buffer, size_t capacity, const wchar_t *format, ...)
{
    va_list arguments;
    int written;

    if (capacity == 0) {
        return FALSE;
    }
    va_start(arguments, format);
    written = _vsnwprintf(buffer, capacity, format, arguments);
    va_end(arguments);

    if (written < 0 || (size_t)written >= capacity) {
        buffer[capacity - 1] = L'\0';
        return FALSE;
    }
    return TRUE;
}

/* Append one argument to a Windows command line, quoting and escaping it so
 * that the receiving CRT/CommandLineToArgvW parsing yields exactly `argument`.
 * The rules are from "Parsing C++ Command-Line Arguments" (Microsoft Learn):
 *
 *   - every argument is wrapped in double quotes;
 *   - a run of N backslashes before a literal quote becomes 2N+1 backslashes;
 *   - a run of N backslashes before the closing quote becomes 2N backslashes.
 *
 * Always quoting also preserves empty arguments. A separating space is added
 * when the buffer is not empty. Returns FALSE when the result does not fit;
 * the buffer is left NUL-terminated in that case. */
static BOOL append_argument(wchar_t *buffer, size_t capacity, size_t *length,
                            const wchar_t *argument)
{
    size_t at = *length;
    const wchar_t *cursor;

    if (capacity == 0) {
        return FALSE;
    }

    if (at > 0) {
        if (at + 1 >= capacity) {
            buffer[capacity - 1] = L'\0';
            return FALSE;
        }
        buffer[at++] = L' ';
    }
    if (at + 1 >= capacity) {
        buffer[capacity - 1] = L'\0';
        return FALSE;
    }
    buffer[at++] = L'"';

    for (cursor = argument;; cursor++) {
        size_t backslashes = 0;

        while (*cursor == L'\\') {
            backslashes++;
            cursor++;
        }

        if (*cursor == L'\0') {
            /* Double trailing backslashes so they cannot escape the closing
             * quote. */
            if (backslashes * 2 + 1 >= capacity - at) {
                buffer[capacity - 1] = L'\0';
                return FALSE;
            }
            for (size_t i = 0; i < backslashes * 2; i++) {
                buffer[at++] = L'\\';
            }
            buffer[at++] = L'"';
            buffer[at] = L'\0';
            *length = at;
            return TRUE;
        }

        if (*cursor == L'"') {
            /* N backslashes plus a literal quote: 2N+1 backslashes, then the
             * quote. */
            if (backslashes * 2 + 2 >= capacity - at) {
                buffer[capacity - 1] = L'\0';
                return FALSE;
            }
            for (size_t i = 0; i < backslashes * 2 + 1; i++) {
                buffer[at++] = L'\\';
            }
            buffer[at++] = L'"';
        } else {
            if (backslashes + 1 >= capacity - at) {
                buffer[capacity - 1] = L'\0';
                return FALSE;
            }
            for (size_t i = 0; i < backslashes; i++) {
                buffer[at++] = L'\\';
            }
            buffer[at++] = *cursor;
        }
    }
}
