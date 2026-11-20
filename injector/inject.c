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
#include <stdio.h>
#include <wchar.h>

#define MAX_ARGS 32768

static void write_log(const wchar_t *text);
static void fail(const wchar_t *context);
static void fail_message(const wchar_t *message);
static void enable_debug_privilege(void);
static BOOL inject_dll(HANDLE process, const wchar_t *dll_path);

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previous, PWSTR cmdline, int show)
{
    (void)instance;
    (void)previous;
    (void)cmdline;
    (void)show;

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

    _snwprintf(game_exe, MAX_PATH * 2, L"%ls\\bin\\win_x64\\eurotrucks2.exe", argv[1]);
    game_exe[MAX_PATH * 2 - 1] = L'\0';
    if (GetFileAttributesW(game_exe) != INVALID_FILE_ATTRIBUTES) {
        steam_app_id = L"227300";
        _snwprintf(dll_path, MAX_PATH * 2, L"%ls\\core_ets2mp.dll", argv[2]);
    } else {
        _snwprintf(game_exe, MAX_PATH * 2, L"%ls\\bin\\win_x64\\amtrucks.exe", argv[1]);
        game_exe[MAX_PATH * 2 - 1] = L'\0';
        if (GetFileAttributesW(game_exe) != INVALID_FILE_ATTRIBUTES) {
            steam_app_id = L"270880";
            _snwprintf(dll_path, MAX_PATH * 2, L"%ls\\core_atsmp.dll", argv[2]);
        } else {
            fail_message(
                L"Could not find bin\\win_x64\\eurotrucks2.exe or amtrucks.exe.\n\n"
                L"Make sure the Windows version of the game is installed: enable "
                L"Steam Play/Proton for the game once in Steam, then try again.");
            LocalFree(argv);
            return 1;
        }
    }
    dll_path[MAX_PATH * 2 - 1] = L'\0';

    if (GetFileAttributesW(dll_path) == INVALID_FILE_ATTRIBUTES) {
        wchar_t message[MAX_PATH * 2 + 256];
        _snwprintf(message, MAX_PATH * 2 + 256,
                   L"TruckersMP core DLL is missing:\n%ls\n\n"
                   L"Click \"Install / update client\" in the launcher first.",
                   dll_path);
        message[MAX_PATH * 2 + 255] = L'\0';
        fail_message(message);
        LocalFree(argv);
        return 1;
    }

    /* Assemble the game command line. */
    wchar_t command[MAX_ARGS];
    int written = _snwprintf(command, MAX_ARGS, L"\"%ls\"", game_exe);
    if (written < 0 || written >= MAX_ARGS) {
        fail_message(L"The game path is too long.");
        LocalFree(argv);
        return 1;
    }

    if (argc == 3) {
        written += _snwprintf(command + written, MAX_ARGS - written,
                              L" -nointro -64bit");
    } else {
        for (int i = 3; i < argc; i++) {
            int available = MAX_ARGS - written;
            if (available <= 1) {
                fail_message(L"The game options are too long.");
                LocalFree(argv);
                return 1;
            }
            int added = _snwprintf(command + written, available, L" %ls", argv[i]);
            if (added < 0 || added >= available) {
                fail_message(L"The game options are too long.");
                LocalFree(argv);
                return 1;
            }
            written += added;
        }
    }
    command[MAX_ARGS - 1] = L'\0';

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
        _snwprintf(message, MAX_PATH * 2 + 512,
                   L"TruckersMP core DLL failed to load:\n%ls\n\n"
                   L"The game was stopped instead of starting without TruckersMP.\n"
                   L"Install or update the client files and try again.",
                   dll_path);
        message[MAX_PATH * 2 + 511] = L'\0';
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
    _snwprintf(message, 2048, L"%ls\n\nError %lu: %ls", context, (unsigned long)error,
               system_message[0] ? system_message : L"(unknown error)");
    message[2047] = L'\0';
    write_log(message);
    MessageBoxW(NULL, message, L"TruckersMP Linux Launcher", MB_ICONERROR | MB_OK);
}

static void fail_message(const wchar_t *message)
{
    write_log(message);
    MessageBoxW(NULL, message, L"TruckersMP Linux Launcher", MB_ICONERROR | MB_OK);
}

static void write_log(const wchar_t *text)
{
    wchar_t temp_path[MAX_PATH];
    if (GetTempPathW(MAX_PATH, temp_path) == 0) {
        return;
    }
    wchar_t log_path[MAX_PATH];
    _snwprintf(log_path, MAX_PATH, L"%ls\\truckersmp-linux-injector.log", temp_path);
    log_path[MAX_PATH - 1] = L'\0';

    HANDLE file = CreateFileW(log_path, FILE_APPEND_DATA, FILE_SHARE_READ,
                              NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        return;
    }
    DWORD written = 0;
    WriteFile(file, text, (DWORD)(wcslen(text) * sizeof(wchar_t)), &written, NULL);
    WriteFile(file, L"\r\n", 4, &written, NULL);
    CloseHandle(file);
}
