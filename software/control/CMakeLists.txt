cmake_minimum_required(VERSION 3.20)

include(cmake/arm-none-eabi.cmake)
include(cmake/stm32g474.cmake)

project(supercap C CXX ASM)

if(NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE "Debug" CACHE STRING "Build type: Debug, Release, Fastest, RelWithDebInfo" FORCE)
endif()

if(CMAKE_BUILD_TYPE STREQUAL "Debug")
    add_compile_options(-Og -g)
elseif(CMAKE_BUILD_TYPE STREQUAL "Release")
    add_compile_options(-Os)
elseif(CMAKE_BUILD_TYPE STREQUAL "Fastest")
    add_compile_options(-O3)
elseif(CMAKE_BUILD_TYPE STREQUAL "RelWithDeb")
    add_compile_options(-Os -g)
endif()

if(MSVC)
    add_compile_options(/utf-8)
elseif(CMAKE_C_COMPILER_ID STREQUAL "GNU" OR CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
    add_compile_options(-fexec-charset=utf-8 -finput-charset=utf-8)
endif()

set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_C_STANDARD 11)

set(LINKER_SCRIPT ${CMAKE_SOURCE_DIR}/stm32g474rbtx_flash.ld)

add_subdirectory(lib/cube)

add_subdirectory(${CMAKE_SOURCE_DIR}/../sdk/referee ${CMAKE_BINARY_DIR}/referee)

add_subdirectory(src)

add_executable(firmware.elf
    startup_stm32g474xx.s
)

target_link_libraries(firmware.elf
    app_lib
)

add_compile_options(${MCU_FLAGS})
set(CMAKE_ASM_FLAGS "${CMAKE_ASM_FLAGS} -mcpu=cortex-m4 -mthumb")

target_compile_options(firmware.elf PRIVATE
    ${MCU_FLAGS}

    -fdata-sections
    -ffunction-sections
    -fstack-usage

    -Wall
    -Wextra
    -Wshadow
    -Wdouble-promotion
    -Wlogical-op
    -Wpointer-arith
)

target_link_options(firmware.elf PRIVATE
    ${MCU_FLAGS}
    -T${LINKER_SCRIPT}
    -specs=nano.specs
    --specs=nosys.specs
    -Wl,--gc-sections
    -Wl,-Map=${CMAKE_BINARY_DIR}/firmware.map
)

# message(STATUS ")

add_custom_command(TARGET firmware.elf POST_BUILD
    COMMAND ${CMAKE_OBJCOPY} -O ihex
            $<TARGET_FILE:firmware.elf> firmware.hex
    COMMAND ${CMAKE_OBJCOPY} -O binary
            $<TARGET_FILE:firmware.elf> firmware.bin
    COMMAND ${CMAKE_COMMAND}
            -DCMAKE_SIZE=${CMAKE_SIZE}
            -DELF_FILE=$<TARGET_FILE:firmware.elf>
            -DLINKER_SCRIPT=${LINKER_SCRIPT}
            -P ${CMAKE_SOURCE_DIR}/cmake/check_memory.cmake
    COMMAND ${CMAKE_COMMAND} -E cmake_echo_color --green "Build complete successfully"
    COMMAND ${CMAKE_COMMAND} -E echo "Build type: ${CMAKE_BUILD_TYPE}"
    COMMAND ${CMAKE_COMMAND} -E echo "ELF file: $<TARGET_FILE:firmware.elf>"
)