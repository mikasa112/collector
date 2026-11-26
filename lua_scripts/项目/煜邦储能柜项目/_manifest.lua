-- 煜邦储能柜项目脚本注册总纲（放置后只有这里列出的脚本会被加载）
return {
    -- cloud.lua 读取计划曲线上送云端，并接收云端下发的新增/修改/软删除（主表和明细表均需写权限）
    { file = "cloud.lua", db = { read = {}, write = { "t_plan_curve_master", "t_plan_curve_detail" } } },
    "关口表和计量电表.lua",
    "温湿度控制器.lua",
}
