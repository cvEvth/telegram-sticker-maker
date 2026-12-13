# 收集 FFmpeg 运行时文件（ffmpeg / ffprobe 和 DLL），供构建后复制到程序目录。
#
# 从 FFmpeg 预编译共享库目录（bin / include / lib）创建导入目标 FFmpeg::<lib>。

set(FFMPEG_ROOT "$ENV{FFMPEG_ROOT}" CACHE PATH "Root of an FFmpeg build (bin/include/lib)")

set(FFMPEG_COMPONENTS avformat avcodec avfilter avutil swscale swresample)

if(NOT EXISTS "${FFMPEG_ROOT}/include/libavcodec/avcodec.h")
    message(FATAL_ERROR "FFmpeg not found: set FFMPEG_ROOT to an FFmpeg shared build (got '${FFMPEG_ROOT}')")
endif()

if(NOT WIN32)
    message(FATAL_ERROR "cmake/FFmpeg.cmake supports Windows only; port other platforms here")
endif()

foreach(component IN LISTS FFMPEG_COMPONENTS)
    file(GLOB _dll "${FFMPEG_ROOT}/bin/${component}-*.dll")
    if(NOT _dll OR NOT EXISTS "${FFMPEG_ROOT}/lib/${component}.lib")
        message(FATAL_ERROR "FFmpeg component '${component}' missing under ${FFMPEG_ROOT}")
    endif()
    add_library(FFmpeg::${component} SHARED IMPORTED)
    set_target_properties(FFmpeg::${component} PROPERTIES
        IMPORTED_IMPLIB "${FFMPEG_ROOT}/lib/${component}.lib"
        IMPORTED_LOCATION "${_dll}"
        INTERFACE_INCLUDE_DIRECTORIES "${FFMPEG_ROOT}/include")
endforeach()

file(GLOB FFMPEG_RUNTIME_FILES
    "${FFMPEG_ROOT}/bin/*.dll"
    "${FFMPEG_ROOT}/bin/ffmpeg.exe"
    "${FFMPEG_ROOT}/bin/ffprobe.exe")
