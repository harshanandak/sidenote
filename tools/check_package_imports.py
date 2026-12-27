"""Check the native imports in a Velopack release artifact without running it."""

import argparse
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path, PurePosixPath
import re
import struct
import sys
import tempfile
from xml.etree import ElementTree
from zipfile import BadZipFile, ZIP_DEFLATED, ZipFile
import zlib


PE_SUFFIXES = {".dll", ".exe"}
WINDOWS_DLLS = frozenset("""
    advapi32.dll bcrypt.dll bcryptprimitives.dll combase.dll comctl32.dll comdlg32.dll
    crypt32.dll dbghelp.dll dwmapi.dll dwrite.dll dxgi.dll gdi32.dll imm32.dll
    iphlpapi.dll kernel32.dll mmdevapi.dll msvcrt.dll ntdll.dll ole32.dll oleaut32.dll
    propsys.dll psapi.dll secur32.dll setupapi.dll shell32.dll shlwapi.dll uiautomationcore.dll user32.dll
    userenv.dll uxtheme.dll winhttp.dll ws2_32.dll
""".split())
# Driver-provided loaders allowed only as delay-load imports, never hard imports.
DELAY_LOAD_ONLY_DLLS = frozenset({"vulkan-1.dll"})
VC143_X64_DLLS = {
    "concrt140.dll", "msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll",
}
# Windows 11 10.0.26300 System32\apisetschema.dll (ApiSetSchema v6) api-ms-win-* contracts.
API_SET_CONTRACT_RE = re.compile(
    r"((?:api|ext)-ms-[a-z0-9-]+-l(?:0|[1-9]\d*)-(?:0|[1-9]\d*))-(0|[1-9]\d*)\.dll"
)
API_SET_CONTRACTS = {
    contract: int(build)
    for entry in """
    api-ms-win-appmodel-advertisingid-l1-1-0 api-ms-win-appmodel-identity-l1-2-0
    api-ms-win-appmodel-lifecyclepolicy-l1-1-0 api-ms-win-appmodel-runtime-internal-l1-1-11
    api-ms-win-appmodel-runtime-l1-1-7 api-ms-win-appmodel-state-l1-1-2 api-ms-win-appmodel-state-l1-2-0
    api-ms-win-appmodel-unlock-l1-1-0 api-ms-win-audiocore-spatial-config-l1-1-0
    api-ms-win-base-bootconfig-l1-1-0 api-ms-win-base-util-l1-1-0
    api-ms-win-composition-redirection-l1-1-0 api-ms-win-composition-windowmanager-l1-1-0
    api-ms-win-containers-cmclient-l1-1-1 api-ms-win-containers-cmclient-l1-2-0
    api-ms-win-containers-cmclient-l1-3-0 api-ms-win-containers-cmclient-l1-4-0
    api-ms-win-containers-cmclient-l1-5-3 api-ms-win-containers-cmdiagclient-l1-1-2
    api-ms-win-containers-cmservicingclient-l1-1-1 api-ms-win-containers-cmservicingclient-l1-2-2
    api-ms-win-core-apiquery-l1-1-2 api-ms-win-core-apiquery-l2-1-1 api-ms-win-core-appcompat-l1-1-1
    api-ms-win-core-appinit-l1-1-0 api-ms-win-core-atoms-l1-1-0 api-ms-win-core-backgroundtask-l1-1-0
    api-ms-win-core-bicltapi-l1-1-6 api-ms-win-core-biplmapi-l1-1-5 api-ms-win-core-biplmapi-l1-2-0
    api-ms-win-core-biptcltapi-l1-1-7 api-ms-win-core-calendar-l1-1-0 api-ms-win-core-com-l1-1-3
    api-ms-win-core-com-l2-1-1 api-ms-win-core-com-midlproxystub-l1-1-0
    api-ms-win-core-com-private-l1-1-1 api-ms-win-core-com-private-l1-2-0
    api-ms-win-core-com-private-l1-3-1 api-ms-win-core-comm-l1-1-2
    api-ms-win-core-commandlinetoargv-l1-1-0 api-ms-win-core-console-ansi-l2-1-0
    api-ms-win-core-console-internal-l1-1-0 api-ms-win-core-console-l1-1-0
    api-ms-win-core-console-l1-2-2 api-ms-win-core-console-l2-1-0 api-ms-win-core-console-l2-2-0
    api-ms-win-core-console-l3-1-0 api-ms-win-core-console-l3-2-0 api-ms-win-core-crt-l1-1-0
    api-ms-win-core-crt-l2-1-0 api-ms-win-core-datetime-l1-1-2 api-ms-win-core-debug-l1-1-2
    api-ms-win-core-debug-minidump-l1-1-0 api-ms-win-core-delayload-l1-1-1
    api-ms-win-core-enclave-l1-1-1 api-ms-win-core-errorhandling-l1-1-3
    api-ms-win-core-featurestaging-l1-1-1 api-ms-win-core-featuretoggles-l1-1-0
    api-ms-win-core-fibers-l1-1-2 api-ms-win-core-fibers-l2-1-1 api-ms-win-core-file-ansi-l1-1-0
    api-ms-win-core-file-ansi-l2-1-0 api-ms-win-core-file-fromapp-l1-1-0 api-ms-win-core-file-l1-1-1
    api-ms-win-core-file-l1-2-5 api-ms-win-core-file-l2-1-4 api-ms-win-core-firmware-l1-1-0
    api-ms-win-core-guard-l1-1-0 api-ms-win-core-handle-l1-1-0 api-ms-win-core-heap-l1-1-0
    api-ms-win-core-heap-l1-2-0 api-ms-win-core-heap-l2-1-0 api-ms-win-core-heap-obsolete-l1-1-0
    api-ms-win-core-interlocked-l1-1-1 api-ms-win-core-interlocked-l1-2-0 api-ms-win-core-io-l1-1-1
    api-ms-win-core-ioring-l1-1-2 api-ms-win-core-job-l1-1-0 api-ms-win-core-job-l2-1-1
    api-ms-win-core-kernel32-legacy-ansi-l1-1-0 api-ms-win-core-kernel32-legacy-l1-1-7
    api-ms-win-core-kernel32-private-l1-1-2 api-ms-win-core-kernel32-private-l1-2-0
    api-ms-win-core-largeinteger-l1-1-0 api-ms-win-core-libraryloader-l1-1-1
    api-ms-win-core-libraryloader-l1-2-3 api-ms-win-core-libraryloader-l2-1-0
    api-ms-win-core-libraryloader-private-l1-1-0 api-ms-win-core-localization-ansi-l1-1-0
    api-ms-win-core-localization-l1-1-0 api-ms-win-core-localization-l1-2-4
    api-ms-win-core-localization-l2-1-0 api-ms-win-core-localization-obsolete-l1-1-0
    api-ms-win-core-localization-obsolete-l1-2-0 api-ms-win-core-localization-obsolete-l1-3-0
    api-ms-win-core-localization-private-l1-1-0 api-ms-win-core-localregistry-l1-1-0
    api-ms-win-core-marshal-l1-1-0 api-ms-win-core-memory-l1-1-9 api-ms-win-core-misc-l1-1-0
    api-ms-win-core-multipleproviderrouter-l1-1-0 api-ms-win-core-namedpipe-ansi-l1-1-1
    api-ms-win-core-namedpipe-l1-1-0 api-ms-win-core-namedpipe-l1-2-2
    api-ms-win-core-namespace-ansi-l1-1-0 api-ms-win-core-namespace-l1-1-0
    api-ms-win-core-normalization-l1-1-0 api-ms-win-core-path-l1-1-0 api-ms-win-core-pcw-l1-1-0
    api-ms-win-core-perfcounters-l1-1-0 api-ms-win-core-perfcounters-l1-2-0
    api-ms-win-core-privateprofile-l1-1-1 api-ms-win-core-processenvironment-ansi-l1-1-0
    api-ms-win-core-processenvironment-l1-1-1 api-ms-win-core-processenvironment-l1-2-0
    api-ms-win-core-processsecurity-l1-1-0 api-ms-win-core-processsnapshot-l1-1-0
    api-ms-win-core-processthreads-l1-1-8 api-ms-win-core-processtopology-l1-1-0
    api-ms-win-core-processtopology-l1-2-0 api-ms-win-core-processtopology-obsolete-l1-1-1
    api-ms-win-core-processtopology-private-l1-1-0 api-ms-win-core-profile-l1-1-0
    api-ms-win-core-psapi-ansi-l1-1-0 api-ms-win-core-psapi-l1-1-0 api-ms-win-core-psapi-obsolete-l1-1-0
    api-ms-win-core-psapiansi-l1-1-0 api-ms-win-core-psm-app-l1-1-0 api-ms-win-core-psm-appnotify-l1-1-1
    api-ms-win-core-psm-info-l1-1-1 api-ms-win-core-psm-key-l1-1-3 api-ms-win-core-psm-plm-l1-1-3
    api-ms-win-core-psm-plm-l1-2-0 api-ms-win-core-psm-plm-l1-3-0 api-ms-win-core-psm-rtimer-l1-1-1
    api-ms-win-core-psm-tc-l1-1-1 api-ms-win-core-quirks-l1-1-1 api-ms-win-core-realtime-l1-1-2
    api-ms-win-core-registry-fromapp-l1-1-0 api-ms-win-core-registry-l1-1-2
    api-ms-win-core-registry-l2-1-0 api-ms-win-core-registry-l2-2-0 api-ms-win-core-registry-l2-3-0
    api-ms-win-core-registry-private-l1-1-0 api-ms-win-core-registryuserspecific-l1-1-0
    api-ms-win-core-rtlsupport-l1-1-1 api-ms-win-core-rtlsupport-l1-2-2
    api-ms-win-core-shlwapi-legacy-l1-1-0 api-ms-win-core-shlwapi-obsolete-l1-1-0
    api-ms-win-core-shlwapi-obsolete-l1-2-0 api-ms-win-core-shutdown-ansi-l1-1-0
    api-ms-win-core-shutdown-l1-1-1 api-ms-win-core-sidebyside-ansi-l1-1-0
    api-ms-win-core-sidebyside-l1-1-0 api-ms-win-core-slapi-l1-1-0 api-ms-win-core-state-helpers-l1-1-0
    api-ms-win-core-string-l1-1-0 api-ms-win-core-string-l2-1-1 api-ms-win-core-string-obsolete-l1-1-1
    api-ms-win-core-stringansi-l1-1-0 api-ms-win-core-stringloader-l1-1-1
    api-ms-win-core-synch-ansi-l1-1-0 api-ms-win-core-synch-l1-1-1 api-ms-win-core-synch-l1-2-1
    api-ms-win-core-sysinfo-l1-1-1 api-ms-win-core-sysinfo-l1-2-8 api-ms-win-core-sysinfo-l2-1-0
    api-ms-win-core-systemtopology-l1-1-2 api-ms-win-core-textinput-client-l1-1-1
    api-ms-win-core-textinput-client-l1-2-0 api-ms-win-core-threadpool-l1-1-0
    api-ms-win-core-threadpool-l1-2-0 api-ms-win-core-threadpool-legacy-l1-1-0
    api-ms-win-core-threadpool-private-l1-1-0 api-ms-win-core-timezone-l1-1-1
    api-ms-win-core-timezone-private-l1-1-0 api-ms-win-core-toolhelp-l1-1-1 api-ms-win-core-ums-l1-1-0
    api-ms-win-core-url-l1-1-0 api-ms-win-core-util-l1-1-1 api-ms-win-core-version-l1-1-1
    api-ms-win-core-version-private-l1-1-0 api-ms-win-core-versionansi-l1-1-1
    api-ms-win-core-windowsceip-l1-1-0 api-ms-win-core-windowserrorreporting-l1-1-3
    api-ms-win-core-winrt-error-l1-1-1 api-ms-win-core-winrt-errorprivate-l1-1-1
    api-ms-win-core-winrt-l1-1-0 api-ms-win-core-winrt-propertysetprivate-l1-1-1
    api-ms-win-core-winrt-registration-l1-1-0 api-ms-win-core-winrt-robuffer-l1-1-0
    api-ms-win-core-winrt-roparameterizediid-l1-1-0 api-ms-win-core-winrt-string-l1-1-1
    api-ms-win-core-wow64-l1-1-3 api-ms-win-core-xstate-l1-1-3 api-ms-win-core-xstate-l2-1-2
    api-ms-win-coremessaging-host-l1-1-0 api-ms-win-coreui-secruntime-l1-1-0 api-ms-win-crt-conio-l1-1-0
    api-ms-win-crt-convert-l1-1-0 api-ms-win-crt-environment-l1-1-0 api-ms-win-crt-filesystem-l1-1-0
    api-ms-win-crt-heap-l1-1-0 api-ms-win-crt-locale-l1-1-0 api-ms-win-crt-math-l1-1-0
    api-ms-win-crt-multibyte-l1-1-0 api-ms-win-crt-private-l1-1-0 api-ms-win-crt-process-l1-1-0
    api-ms-win-crt-runtime-l1-1-0 api-ms-win-crt-stdio-l1-1-0 api-ms-win-crt-string-l1-1-0
    api-ms-win-crt-time-l1-1-0 api-ms-win-crt-utility-l1-1-0 api-ms-win-deprecated-apis-advapi-l1-1-0
    api-ms-win-deprecated-apis-legacy-l1-1-0 api-ms-win-deprecated-apis-legacy-l1-2-0
    api-ms-win-deprecated-apis-obsolete-l1-1-0 api-ms-win-devices-config-l1-1-2
    api-ms-win-devices-query-l1-1-1 api-ms-win-devices-swdevice-l1-1-1
    api-ms-win-downlevel-advapi32-l1-1-0 api-ms-win-downlevel-advapi32-l2-1-0
    api-ms-win-downlevel-advapi32-l3-1-0 api-ms-win-downlevel-advapi32-l4-1-0
    api-ms-win-downlevel-kernel32-l1-1-0 api-ms-win-downlevel-kernel32-l2-1-0
    api-ms-win-downlevel-normaliz-l1-1-0 api-ms-win-downlevel-ole32-l1-1-0
    api-ms-win-downlevel-shell32-l1-1-0 api-ms-win-downlevel-shlwapi-l1-1-0
    api-ms-win-downlevel-shlwapi-l2-1-0 api-ms-win-downlevel-user32-l1-1-0
    api-ms-win-downlevel-version-l1-1-0 api-ms-win-dwmapi-l1-1-0 api-ms-win-dx-d3dkmt-l1-1-9
    api-ms-win-eventing-classicprovider-l1-1-0 api-ms-win-eventing-consumer-l1-1-2
    api-ms-win-eventing-controller-l1-1-1 api-ms-win-eventing-legacy-l1-1-0
    api-ms-win-eventing-obsolete-l1-1-0 api-ms-win-eventing-provider-l1-1-0
    api-ms-win-eventing-tdh-l1-1-2 api-ms-win-eventlog-legacy-l1-1-0
    api-ms-win-gaming-deviceinformation-l1-1-0 api-ms-win-gaming-expandedresources-l1-1-0
    api-ms-win-gaming-experience-l1-1-0 api-ms-win-gaming-tcui-l1-1-4 api-ms-win-gdi-dpiinfo-l1-1-0
    api-ms-win-gdi-internal-uap-l1-1-0 api-ms-win-ham-apphistory-l1-1-0 api-ms-win-ham-hamplm-l1-1-0
    api-ms-win-http-time-l1-1-0 api-ms-win-input-ie-interactioncontext-l1-1-0
    api-ms-win-legacy-shlwapi-l1-1-0 api-ms-win-mm-joystick-l1-1-0 api-ms-win-mm-mci-l1-1-0
    api-ms-win-mm-misc-l1-1-1 api-ms-win-mm-misc-l2-1-0 api-ms-win-mm-mme-l1-1-0
    api-ms-win-mm-playsound-l1-1-0 api-ms-win-mm-time-l1-1-0 api-ms-win-net-isolation-l1-1-1
    api-ms-win-networking-interfacecontexts-l1-1-0 api-ms-win-ngc-serialization-l1-1-2
    api-ms-win-ntuser-ie-message-l1-1-0 api-ms-win-ntuser-ie-window-l1-1-0
    api-ms-win-ntuser-ie-wmpointer-l1-1-0 api-ms-win-ntuser-rectangle-l1-1-0
    api-ms-win-ntuser-sysparams-l1-1-0 api-ms-win-obsolete-localization-l1-1-0
    api-ms-win-obsolete-psapi-l1-1-0 api-ms-win-obsolete-shlwapi-l1-1-0 api-ms-win-ole32-ie-l1-1-0
    api-ms-win-oobe-notification-l1-1-0 api-ms-win-perf-legacy-l1-1-0 api-ms-win-power-base-l1-1-0
    api-ms-win-power-limitsmanagement-l1-1-0 api-ms-win-power-setting-l1-1-1
    api-ms-win-privacy-coreprivacysettingsstore-l1-1-0 api-ms-win-ro-typeresolution-l1-1-1
    api-ms-win-rtcore-minuser-private-l1-1-1 api-ms-win-rtcore-navigation-l1-1-0
    api-ms-win-rtcore-ntuser-clipboard-l1-1-0 api-ms-win-rtcore-ntuser-draw-l1-1-0
    api-ms-win-rtcore-ntuser-powermanagement-l1-1-0 api-ms-win-rtcore-ntuser-private-l1-1-11
    api-ms-win-rtcore-ntuser-shell-l1-1-0 api-ms-win-rtcore-ntuser-synch-l1-1-0
    api-ms-win-rtcore-ntuser-window-l1-1-0 api-ms-win-rtcore-ntuser-winevent-l1-1-0
    api-ms-win-rtcore-ntuser-wmpointer-l1-1-3 api-ms-win-rtcore-ntuser-wmpointer-l1-2-0
    api-ms-win-rtcore-ole32-clipboard-l1-1-1 api-ms-win-rtcore-session-l1-1-0
    api-ms-win-security-accesshlpr-l1-1-0 api-ms-win-security-activedirectoryclient-l1-1-1
    api-ms-win-security-appcontainer-l1-1-0 api-ms-win-security-audit-l1-1-1
    api-ms-win-security-base-ansi-l1-1-0 api-ms-win-security-base-l1-1-1 api-ms-win-security-base-l1-2-2
    api-ms-win-security-base-private-l1-1-2 api-ms-win-security-capability-l1-1-1
    api-ms-win-security-cpwl-l1-1-0 api-ms-win-security-credentials-l1-1-0
    api-ms-win-security-credentials-l2-1-1 api-ms-win-security-cryptoapi-l1-1-0
    api-ms-win-security-grouppolicy-l1-1-0 api-ms-win-security-isolatedcontainer-l1-1-1
    api-ms-win-security-isolationapi-l1-1-0 api-ms-win-security-isolationapi-l1-2-0
    api-ms-win-security-isolationpolicy-l1-1-0 api-ms-win-security-isolationpolicy-l1-2-0
    api-ms-win-security-licenseprotection-l1-1-0 api-ms-win-security-logon-l1-1-1
    api-ms-win-security-lsalookup-ansi-l2-1-0 api-ms-win-security-lsalookup-l1-1-2
    api-ms-win-security-lsalookup-l2-1-1 api-ms-win-security-lsapolicy-l1-1-2
    api-ms-win-security-provider-ansi-l1-1-0 api-ms-win-security-provider-l1-1-0
    api-ms-win-security-sddl-ansi-l1-1-0 api-ms-win-security-sddl-l1-1-0
    api-ms-win-security-sddl-private-l1-1-0 api-ms-win-security-sddlparsecond-l1-1-1
    api-ms-win-security-systemfunctions-l1-1-0 api-ms-win-security-trustee-l1-1-2
    api-ms-win-service-core-ansi-l1-1-1 api-ms-win-service-core-l1-1-5 api-ms-win-service-legacy-l1-1-0
    api-ms-win-service-management-l1-1-0 api-ms-win-service-management-l2-1-0
    api-ms-win-service-private-l1-1-5 api-ms-win-service-private-l1-2-2 api-ms-win-service-winsvc-l1-1-0
    api-ms-win-service-winsvc-l1-2-0 api-ms-win-shcore-comhelpers-l1-1-0
    api-ms-win-shcore-obsolete-l1-1-0 api-ms-win-shcore-path-l1-1-0 api-ms-win-shcore-registry-l1-1-1
    api-ms-win-shcore-scaling-l1-1-2 api-ms-win-shcore-stream-l1-1-0
    api-ms-win-shcore-stream-winrt-l1-1-0 api-ms-win-shcore-sysinfo-l1-1-0
    api-ms-win-shcore-taskpool-l1-1-0 api-ms-win-shcore-thread-l1-1-0
    api-ms-win-shcore-unicodeansi-l1-1-0 api-ms-win-shell-associations-l1-1-3
    api-ms-win-shell-changenotify-l1-1-1 api-ms-win-shell-dataobject-l1-1-1
    api-ms-win-shell-namespace-l1-1-1 api-ms-win-shell-shdirectory-l1-1-0
    api-ms-win-shell-shell32legacy-shdirectory-l1-1-0 api-ms-win-shell-shellcom-l1-1-0
    api-ms-win-shell-shellfolders-l1-1-1 api-ms-win-shlwapi-ie-l1-1-0
    api-ms-win-shlwapi-winrt-storage-l1-1-1 api-ms-win-stateseparation-helpers-l1-1-1
    api-ms-win-storage-exports-external-l1-1-2 api-ms-win-storage-exports-internal-l1-1-0
    api-ms-win-storage-reserve-l1-1-0 api-ms-win-winrt-search-folder-l1-1-1 api-ms-win-wsl-api-l1-1-0
""".split()
    for contract, build in (entry.rsplit("-", 1),)
}
API_SET_PREFIXES = ("api-ms-", "ext-ms-")


def is_known_api_set(dll):
    """Accept an API-set DLL only when its family and l<major>-<minor> contract appear in API_SET_CONTRACTS and its build number is at most the listed maximum."""
    match = API_SET_CONTRACT_RE.fullmatch(dll)
    if not match:
        return False
    max_build = API_SET_CONTRACTS.get(match.group(1))
    return max_build is not None and int(match.group(2)) <= max_build


def missing_import_error(path, dll):
    if dll.startswith(API_SET_PREFIXES):
        return (
            f"{path}: unknown API-set contract {dll} "
            "(if it is a real Windows contract, add it to API_SET_CONTRACTS in tools/check_package_imports.py)"
        )
    return f"{path}: missing imported DLL {dll}"


def pe_imports(data):
    if data[:2] != b"MZ":
        raise ValueError("missing DOS signature")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("missing PE signature")
    machine, section_count, _, _, _, optional_size, _ = struct.unpack_from("<HHIIIHH", data, pe + 4)
    optional = pe + 24
    sections_offset = optional + optional_size
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic == 0x10B:
        image_base = struct.unpack_from("<I", data, optional + 28)[0]
        directory_offset = optional + 96
    elif magic == 0x20B:
        image_base = struct.unpack_from("<Q", data, optional + 24)[0]
        directory_offset = optional + 112
    else:
        raise ValueError(f"unknown PE optional header {magic:#x}")
    if directory_offset > sections_offset:
        raise ValueError("truncated PE optional header")
    directory_count = struct.unpack_from("<I", data, directory_offset - 4)[0]
    if directory_offset + 8 * directory_count > sections_offset:
        raise ValueError("truncated PE data directories")
    headers_size = struct.unpack_from("<I", data, optional + 60)[0]
    sections = [struct.unpack_from("<III", data, sections_offset + i * 40 + 12)
                for i in range(section_count)]

    def file_span(rva):
        if 0 < rva < headers_size <= len(data):
            return rva, headers_size
        for address, raw_size, raw_start in sections:
            if address <= rva < address + raw_size and raw_start + raw_size <= len(data):
                return raw_start + rva - address, raw_start + raw_size
        raise ValueError(f"unmapped PE address {rva:#x}")

    imports = set()
    delay_imports = set()
    for index, words, name_field in ((1, 5, 3), (13, 8, 1)):
        if directory_count <= index:
            continue
        rva, size = struct.unpack_from("<II", data, directory_offset + index * 8)
        if not rva and not size:
            continue
        if not rva:
            raise ValueError("missing PE import directory address")
        start, end = file_span(rva)
        if start + size > end:
            raise ValueError("truncated PE import directory")
        width = words * 4
        for offset in range(start, start + size - width + 1, width):
            descriptor = struct.unpack_from(f"<{words}I", data, offset)
            if not any(descriptor):
                break
            name_rva = descriptor[name_field]
            if index == 13 and not descriptor[0] & 1:
                name_rva -= image_base
            name_start, name_limit = file_span(name_rva)
            name_end = data.find(b"\0", name_start, name_limit)
            if name_end <= name_start:
                raise ValueError("empty or unterminated PE import name")
            name = data[name_start:name_end].decode("ascii").casefold()
            (delay_imports if index == 13 else imports).add(name)
        else:
            raise ValueError("unterminated PE import directory")
    return machine, imports, delay_imports


def check_binaries(binaries, runtimes, extra_windows_dlls=frozenset()):
    parsed = {}
    shipped = set()
    errors = []
    for path, data in binaries:
        if path.is_absolute() or any(
            part.endswith((".", " ")) or any(char in part for char in '\\:<>"|?*')
            for part in path.parts
        ):
            raise ValueError(f"cannot resolve Windows binary path {path}")
        parent, name = path.parent.as_posix().lower(), path.name.lower()
        if (parent, name) in parsed:
            raise ValueError(f"ambiguous Windows binary path {path}")
        machine, imports, delay_imports = None, (), ()
        try:
            machine, imports, delay_imports = pe_imports(data)
        except (ValueError, struct.error) as error:
            errors.append(f"{path}: invalid PE ({error})")
        parsed[parent, name] = path, machine, imports, delay_imports
        if machine is not None and path.suffix.casefold() == ".dll":
            shipped.add((parent, name, machine))

    for (parent, _), (path, machine, imports, delay_imports) in parsed.items():
        allowed = WINDOWS_DLLS | extra_windows_dlls
        if machine == 0x8664 and "vcredist143-x64" in runtimes:
            allowed |= VC143_X64_DLLS
        for dll in sorted(imports):
            if dll not in allowed and not is_known_api_set(dll) and (parent, dll, machine) not in shipped:
                errors.append(missing_import_error(path, dll))
        for dll in sorted(delay_imports):
            if dll in DELAY_LOAD_ONLY_DLLS:
                continue
            if dll not in allowed and not is_known_api_set(dll) and (parent, dll, machine) not in shipped:
                errors.append(missing_import_error(path, dll))
    return errors


def check_release(directory):
    packages = sorted(directory.glob("*-full.nupkg"))
    if len(packages) != 1:
        raise ValueError("expected exactly one Velopack full package")
    with ZipFile(packages[0]) as package:
        members = {entry: PurePosixPath(entry.filename) for entry in package.infolist()
                   if not entry.is_dir()}
        manifests = [entry for entry, path in members.items()
                     if path.parent == PurePosixPath(".") and path.suffix == ".nuspec"]
        if len(manifests) != 1:
            raise ValueError("expected exactly one package manifest")
        metadata = ElementTree.fromstring(package.read(manifests[0]))
        # Velopack writes the pack --framework argument into runtimeDependencies.
        runtime_list = metadata.findtext("{*}metadata/{*}runtimeDependencies", default="")
        runtimes = {runtime.strip().casefold() for runtime in runtime_list.split(",")}
        binaries = {entry: path for entry, path in members.items() if path.suffix.casefold() in PE_SUFFIXES}
        if not binaries:
            raise ValueError("full package contains no Windows binaries")
        errors = check_binaries(((path, package.read(entry)) for entry, path in binaries.items()), runtimes)

    # The setup executable must load before it can install any prerequisites.
    outer = sorted(path for path in directory.rglob("*") if path.is_file() and path.suffix.casefold() in PE_SUFFIXES)
    errors.extend(check_binaries(((path.relative_to(directory), path.read_bytes()) for path in outer), ()))
    return errors, len(binaries) + len(outer)


def fixture_pe(dll=None, *, delay=False, delay_va=False, hard_dll=None, machine=0x8664):
    if hard_dll is not None and not delay:
        raise ValueError("hard_dll requires delay=True")
    image_base = 0x400000
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", data, 0x84, machine, 1, 0, 0, 0, 240, 0x2000)
    optional = 0x98
    struct.pack_into("<H", data, optional, 0x20B)
    struct.pack_into("<Q", data, optional + 24, image_base)
    struct.pack_into("<I", data, optional + 60, 0x200)
    struct.pack_into("<I", data, optional + 108, 16)
    section = optional + 240
    struct.pack_into("<8sIIII", data, section, b".rdata", 0x200, 0x1000, 0x200, 0x200)
    hard = hard_dll if delay else dll
    delayed = dll if delay else None
    if hard:
        struct.pack_into("<II", data, optional + 112 + 8, 0x1000, 40)
        struct.pack_into("<I", data, 0x20C, 0x1100)
        data[0x300:0x300 + len(hard)] = hard.encode("ascii")
    if delayed:
        struct.pack_into("<II", data, optional + 112 + 13 * 8, 0x1040, 64)
        attrs, name_addr = (0, image_base + 0x1180) if delay_va else (1, 0x1180)
        struct.pack_into("<II", data, 0x240, attrs, name_addr)
        data[0x380:0x380 + len(delayed)] = delayed.encode("ascii")
    return data


def assert_check(root, label, diagnostic=None):
    output = io.StringIO()
    with redirect_stderr(output), redirect_stdout(output):
        result = main([str(root)])
    expected = int(diagnostic is not None)
    if result != expected or (diagnostic and diagnostic not in output.getvalue()):
        raise AssertionError(f"{label}: expected exit {expected}, got {result}\n{output.getvalue()}")


def write_fixture(archive, files, runtimes=""):
    manifest = (
        '<package xmlns="http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd">'
        f"<metadata><runtimeDependencies>{runtimes}</runtimeDependencies></metadata></package>"
    )
    with ZipFile(archive, "w", compression=ZIP_DEFLATED) as package:
        package.writestr("fixture.nuspec", manifest)
        for path, data in files:
            package.writestr(path, data)


def self_test():
    cases = (
        ("VCRUNTIME140.dll", False, "", True),
        ("VCRUNTIME140.dll", False, "vcredist143-x64", False),
        ("VCRUNTIME140.dll", True, "vcredist143-x86", True),
        ("VCRUNTIME140.dll", True, "webview2,VCREDIST143-X64", False),
        ("concrt140.dll", False, "vcredist143-x64", False),
        ("unknown.dll", False, "vcredist143-x64", True),
        ("unknown.dll", True, "", True),
        ("Kernel32.DLL", False, "", False),
        ("combase.dll", False, "", False),
        ("api-ms-win-crt-runtime-l1-1-0.dll", False, "", False),
        ("ext-ms-win-test-l1-1-0.dll", True, "", True),
        ("mmdevapi.dll", False, "", False),
        ("secur32.dll", False, "", False),
        ("vulkan-1.dll", True, "", False),
        ("vulkan-1.dll", False, "", True),
    )
    layouts = (
        ("subfolder copy", "plugins/UNKNOWN.DLL", 0x8664, True),
        ("wrong machine", "UNKNOWN.DLL", 0xAA64, True),
        ("matching copy", "UNKNOWN.DLL", 0x8664, False),
    )
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        archive = root / "fixture-full.nupkg"
        importer = "lib/app/fixture.DLL"
        for dll, delay, runtimes, missing in cases:
            write_fixture(archive, [(importer, fixture_pe(dll, delay=delay))], runtimes)
            diagnostic = missing_import_error(importer, dll.casefold()) if missing else None
            assert_check(root, f"{dll}, delay={delay}, runtimes={runtimes!r}", diagnostic)

        api_set_cases = (
            ("ext-ms-win-test-l1-1-0.dll", False, False, True),
            ("ext-ms-win-test-l1-1-0.dll", True, True, True),
            ("api-ms-win-test-l1-1-0.dll", False, False, True),
            ("api-ms-win-test-l1-1-0.dll", True, False, True),
            ("ext-ms-win-test-sys1-l1-1-0.dll", False, False, True),
            ("api-ms-win-crt-convert-l1-1-0.dll", False, False, False),
            ("api-ms-win-crt-math-l1-1-0.dll", False, False, False),
            ("api-ms-win-core-synch-l1-2-0.dll", False, False, False),
            ("api-ms-win-core-synch-l1-2-1.dll", False, False, False),
            ("api-ms-win-core-path-l1-1-0.dll", False, False, False),
            ("api-ms-win-core-heap-l2-1-0.dll", False, False, False),
            ("api-ms-win-core-com-l1-1-0.dll", False, False, False),
            ("api-ms-win-core-file-l1-1-0.dll", False, False, False),
            ("api-ms-win-core-libraryloader-l1-1-0.dll", False, False, False),
            ("api-ms-win-core-kernel32-legacy-l1-1-1.dll", False, False, False),
            ("api-ms-win-core-sysinfo-l1-2-0.dll", False, False, False),
            ("api-ms-win-security-base-l1-1-0.dll", False, False, False),
            ("api-ms-win-shcore-scaling-l1-1-1.dll", False, False, False),
            ("api-ms-win-downlevel-kernel32-l2-1-0.dll", False, False, False),
            ("api-ms-win-crt-runtime-l1-1-1.dll", False, False, True),
            ("api-ms-win-crt-runtime-l2-1-0.dll", False, False, True),
            ("api-ms-win-core-synch-l1-2-2.dll", False, False, True),
            ("api-ms-win-core-synch-l1-9-0.dll", False, False, True),
            ("api-ms-win-core-synch-l1-2-00.dll", False, False, True),
            ("api-ms-win-core-synch-l1-2-0.drv", False, False, True),
        )
        for dll, delay, delay_va, missing in api_set_cases:
            write_fixture(archive, [(importer, fixture_pe(dll, delay=delay, delay_va=delay_va))])
            diagnostic = missing_import_error(importer, dll.casefold()) if missing else None
            assert_check(root, f"api-set {dll}, delay={delay}, delay_va={delay_va}", diagnostic)

        va_cases = (
            ("unknown.dll", "", True),
            ("vulkan-1.dll", "", False),
            ("VCRUNTIME140.dll", "", True),
            ("VCRUNTIME140.dll", "vcredist143-x64", False),
        )
        for dll, runtimes, missing in va_cases:
            write_fixture(archive, [(importer, fixture_pe(dll, delay=True, delay_va=True))], runtimes)
            diagnostic = f"{importer}: missing imported DLL {dll.casefold()}" if missing else None
            assert_check(root, f"{dll}, delay_va=True, runtimes={runtimes!r}", diagnostic)

        mixed_cases = (
            ("kernel32.dll", "vulkan-1.dll", False, None),
            ("vulkan-1.dll", "kernel32.dll", False, f"{importer}: missing imported DLL vulkan-1.dll"),
            ("kernel32.dll", "unknown.dll", True, f"{importer}: missing imported DLL unknown.dll"),
            ("unknown.dll", "vulkan-1.dll", False, f"{importer}: missing imported DLL unknown.dll"),
            ("unknown.dll", "other.dll", False,
             f"{importer}: missing imported DLL unknown.dll\n{importer}: missing imported DLL other.dll"),
        )
        for hard_dll, delay_dll, delay_va, diagnostic in mixed_cases:
            pe = fixture_pe(delay_dll, delay=True, delay_va=delay_va, hard_dll=hard_dll)
            write_fixture(archive, [(importer, pe)])
            assert_check(root, f"mixed hard={hard_dll} delay={delay_dll} va={delay_va}", diagnostic)

        for label, copy, machine, missing in layouts:
            write_fixture(archive, [(importer, fixture_pe("unknown.dll", delay=True)),
                                    (f"lib/app/{copy}", fixture_pe(machine=machine))])
            diagnostic = f"{importer}: missing imported DLL unknown.dll" if missing else None
            assert_check(root, f"package {label}", diagnostic)

        write_fixture(archive, [(importer, fixture_pe())])
        for label, copy, machine, missing in layouts:
            setup, dll = root / "Setup.exe", root / copy
            setup.write_bytes(fixture_pe("unknown.dll"))
            dll.parent.mkdir(parents=True, exist_ok=True)
            dll.write_bytes(fixture_pe(machine=machine))
            diagnostic = "Setup.exe: missing imported DLL unknown.dll" if missing else None
            assert_check(root, f"outer {label}", diagnostic)
            setup.unlink()
            dll.unlink()

        with ZipFile(archive) as package:
            entry = package.getinfo(importer)
        with archive.open("r+b") as stream:
            # ZIP's fixed local header is 30 bytes. This fixture has no extra fields.
            stream.seek(entry.header_offset + 30 + len(importer))
            stream.write(b"\x07")  # Reserved DEFLATE block type.
        assert_check(root, "corrupt deflate member", "Package import check failed: Error")
    total = len(cases) + len(api_set_cases) + len(va_cases) + len(mixed_cases) + 2 * len(layouts) + 1
    print(f"Package import self-test passed ({total} cases).")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("package_directory", type=Path, nargs="?")
    mode.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        self_test()
        return 0
    try:
        errors, count = check_release(args.package_directory)
    except (BadZipFile, ElementTree.ParseError, OSError, ValueError, zlib.error) as error:
        print(f"Package import check failed: {error}", file=sys.stderr)
        return 1
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked imports in {count} packaged Windows binaries.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
