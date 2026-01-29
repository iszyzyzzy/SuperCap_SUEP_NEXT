#!/bin/bash
if [ -d "build" ]; then
    echo -e "\033[36m正在清理 build 目录...\033[0m"
    rm -rf build/*
    echo -e "\033[32m清理完成！\033[0m"
else
    echo -e "\033[33m未找到 build 目录。\033[0m
fi