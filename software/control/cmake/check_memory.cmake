execute_process(
    COMMAND ${CMAKE_SIZE} --format=berkeley ${ELF_FILE}
    OUTPUT_VARIABLE SIZE_OUTPUT
)

# Berkeley 格式示例：
# text    data     bss     dec     hex filename
# 12345   234      3456    16035   3ea3 firmware.elf

string(REGEX MATCH
    "([0-9]+)[ \t]+([0-9]+)[ \t]+([0-9]+)"
    _match
    "${SIZE_OUTPUT}"
)

set(TEXT ${CMAKE_MATCH_1})
set(DATA ${CMAKE_MATCH_2})
set(BSS  ${CMAKE_MATCH_3})

math(EXPR FLASH_USED "${TEXT} + ${DATA}")
math(EXPR RAM_USED   "${DATA} + ${BSS}")

# Try to read limits from the linker script if available
if(EXISTS "${LINKER_SCRIPT}" AND NOT (DEFINED FLASH_LIMIT AND DEFINED RAM_LIMIT))
    file(READ "${LINKER_SCRIPT}" LD_CONTENT)
    
    # Extract RAM size
    if(LD_CONTENT MATCHES "RAM[^\n]*LENGTH[ \t]*=[ \t]*([0-9]+)([KkMm]?)")
        set(_size "${CMAKE_MATCH_1}")
        set(_unit "${CMAKE_MATCH_2}")
        if(_unit MATCHES "[Kk]")
            math(EXPR RAM_LIMIT "${_size} * 1024")
        elseif(_unit MATCHES "[Mm]")
            math(EXPR RAM_LIMIT "${_size} * 1024 * 1024")
        else()
            set(RAM_LIMIT "${_size}")
        endif()
    endif()

    # Extract FLASH size
    if(LD_CONTENT MATCHES "FLASH[^\n]*LENGTH[ \t]*=[ \t]*([0-9]+)([KkMm]?)")
        set(_size "${CMAKE_MATCH_1}")
        set(_unit "${CMAKE_MATCH_2}")
        if(_unit MATCHES "[Kk]")
            math(EXPR FLASH_LIMIT "${_size} * 1024")
        elseif(_unit MATCHES "[Mm]")
            math(EXPR FLASH_LIMIT "${_size} * 1024 * 1024")
        else()
            set(FLASH_LIMIT "${_size}")
        endif()
    endif()
endif()

function(format_size bytes output_var)
    if(bytes GREATER 1024)
        math(EXPR kb_int "${bytes} / 1024")
        math(EXPR kb_dec "(${bytes} * 100 / 1024) % 100")
        if(kb_dec LESS 10)
            set(kb_dec "0${kb_dec}")
        endif()
        set(${output_var} "${kb_int}.${kb_dec} KB" PARENT_SCOPE)
    else()
        set(${output_var} "${bytes} Bytes" PARENT_SCOPE)
    endif()
endfunction()

format_size(${FLASH_USED} FLASH_USED_STR)
format_size(${RAM_USED}   RAM_USED_STR)

if(DEFINED FLASH_LIMIT AND DEFINED RAM_LIMIT)
    format_size(${FLASH_LIMIT} FLASH_LIMIT_STR)
    format_size(${RAM_LIMIT}   RAM_LIMIT_STR)
    
    math(EXPR FLASH_PERCENT "${FLASH_USED} * 100 / ${FLASH_LIMIT}")
    math(EXPR RAM_PERCENT   "${RAM_USED} * 100 / ${RAM_LIMIT}")

    message(STATUS "========== Memory Usage ==========")
    message(STATUS "Flash:  ${FLASH_USED_STR}  /  ${FLASH_LIMIT_STR}  (${FLASH_PERCENT}%)")
    message(STATUS "RAM  :  ${RAM_USED_STR}  /  ${RAM_LIMIT_STR}  (${RAM_PERCENT}%)")
    message(STATUS "==================================")

    if(FLASH_USED GREATER FLASH_LIMIT)
        message(FATAL_ERROR "❌ Flash overflow: ${FLASH_USED} > ${FLASH_LIMIT}")
    endif()

    if(RAM_USED GREATER RAM_LIMIT)
        message(FATAL_ERROR "❌ RAM overflow: ${RAM_USED} > ${RAM_LIMIT}")
    endif()
else()
    message(STATUS "Flash: ${FLASH_USED_STR}")
    message(STATUS "RAM  : ${RAM_USED_STR}")
    message(WARNING "Memory limits not defined or not found in linker script. Skipping overflow checks.")
endif()
