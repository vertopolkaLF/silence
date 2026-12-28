// A stable root instance prevents duplicate playback endpoints on upgrade.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <setupapi.h>
#include <newdev.h>
#include <string>
#include <cwchar>

static constexpr GUID media = {0x4d36e96c,0xe325,0x11ce,{0xbf,0xc1,0x08,0x00,0x2b,0xe1,0x03,0x18}};
static constexpr wchar_t instance[] = L"ROOT\\SilenceAudio\\0000";
static constexpr wchar_t hardware[] = L"ROOT\\SilenceAudio\0";

struct Devices {
    HDEVINFO list = SetupDiCreateDeviceInfoList(&media, nullptr);
    ~Devices() {
        if (list != INVALID_HANDLE_VALUE) SetupDiDestroyDeviceInfoList(list);
    }
};

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR args, int) {
    SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    const bool remove = wcscmp(args,L"remove") == 0;
    if (!remove && wcscmp(args,L"install") != 0) return ERROR_INVALID_PARAMETER;
    Devices devices;
    if (devices.list == INVALID_HANDLE_VALUE) return GetLastError();
    SP_DEVINFO_DATA dev = {sizeof(dev)};
    const bool installed = SetupDiOpenDeviceInfoW(devices.list,instance,nullptr,0,&dev) != FALSE;
    if (!installed && GetLastError() != ERROR_NO_SUCH_DEVINST) return GetLastError();
    BOOL reboot = FALSE;
    if (remove) {
        if (!installed) return 0;
        if (!DiUninstallDevice(nullptr,devices.list,&dev,0,&reboot)) return GetLastError();
    } else {
        wchar_t path[MAX_PATH];
        DWORD len = GetModuleFileNameW(nullptr,path,MAX_PATH);
        if (!len || len >= MAX_PATH) return ERROR_BAD_PATHNAME;
        std::wstring inf(path,len);
        inf.resize(inf.find_last_of(L'\\')+1);
        inf += L"SilenceAudio.inf";
        // Stage the package through Windows before creating any device.
        if (!SetupCopyOEMInfW(inf.c_str(),nullptr,SPOST_PATH,0,nullptr,0,nullptr,nullptr))
            return GetLastError();
        if (!installed) {
            if (!SetupDiCreateDeviceInfoW(devices.list,instance,&media,nullptr,nullptr,0,&dev)
                || !SetupDiSetDeviceRegistryPropertyW(devices.list,&dev,SPDRP_HARDWAREID,
                       reinterpret_cast<const BYTE*>(hardware),sizeof(hardware))
                || !SetupDiCallClassInstaller(DIF_REGISTERDEVICE,devices.list,&dev))
                return GetLastError();
        }
        if (!UpdateDriverForPlugAndPlayDevicesW(nullptr,hardware,inf.c_str(),INSTALLFLAG_NONINTERACTIVE,&reboot)) {
            const auto error = GetLastError();
            if (installed && error == ERROR_NO_MORE_ITEMS) return 0;
            if (!installed) DiUninstallDevice(nullptr,devices.list,&dev,0,&reboot);
            return error;
        }
    }
    return reboot ? ERROR_SUCCESS_REBOOT_REQUIRED : 0;
}
